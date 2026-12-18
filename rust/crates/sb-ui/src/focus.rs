//! Port of focus.go: the focused view of one session (header, transcript, tool runs/folding,
//! inline widgets, permission & wait cards, question/plan dialogs, pending messages,
//! attachments, mentions/slash commands, terminal & browser panes, composer) plus
//! `FocusHooks` and `View` integration methods (`open_focus`, `show_focus`, `close_focus`).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use caution::{
    button, dialog, dock_panel, glass, hstack, label, panel, rich_text, scroll, shader, text_field, textarea, vstack,
    Align, ContextItem, Dock, Menu, Node, Session, Span, A, FX,
};
use sb_core::agent::SESSION_ORIGIN;
use sb_core::effort::{efforts, shown_effort};
use sb_core::providers::{provider_name, provider_or_claude};
use sb_core::slash::SlashCmd;
use sb_core::style::{BAR_FRAG, MOTION_FPS};
use sb_core::time::clock;
use sb_core::{
    Agent, DiffLine, Draft, Entry, EntryKind, FileDiff, GoTime, Hub, Image, Meta, Pending, Question, QuestionOption,
    Queued, Settings, Snapshot, State, Sub,
};
use sb_widget::{Answer as WidgetAnswer, Widget};
use serde_json::Value;

use crate::attach_view::{thumbs, Tray};
use crate::browser_pane::{BrowserPane, SessionBrowserHost};
use crate::changes_view::finish::{finish_cli, show_finish_chip};
use crate::changes_view::{ChangesHost, ChangesPane, ChangesPaneRef};
use crate::diffview::RowAction;
use crate::focus_head::{
    fit_head_row, label_w, prop_w, stack_gap, stack_w, HEAD_CLEAR, HEAD_EDGE, HEAD_END_GAP, HEAD_LEFT, HEAD_ROW_GAP,
};
use crate::header::button_w;
use crate::icons::{
    session_glyph, state_icon, state_token, thinking, Glint, StateMark, IC_ARCHIVE, IC_BACK, IC_BRAIN, IC_CHECK,
    IC_CIRCLE, IC_FAIL, IC_HAND, IC_LOADER, IC_PAUSE, IC_POWER, IC_RETRY, IC_SQUARE,
};
use crate::image_widget::build_open_image_dialog;
use crate::look::token_rgb_for;
use crate::markdown::{link_spans, link_text, markdown_spans, text_spans, FileLinker};
use crate::measure::{expand_tabs, icon, icon_button, ink_chip, kbd, text_w, trim_lines, wrap_lines};
use crate::mention::{MentionSources, Mentions};
use crate::operator_wall::{
    build_operator_memory, op_slot_after, op_slot_show_with, operator_store, BarPicker,
};
use crate::rail::{plain_activity, resume_label, sidebar_width, waiting_on};
use crate::subview::{subs_viewable_meta, SubView};
use crate::talk_view::{build_discuss_dialog, build_talk_header, hunk_at, populate_selection_bar, send_to_original};
use crate::term_pane::{TermPane, TermStore};
use crate::tile::flag_row_set;
use crate::view::{
    caret_to_end, clip, set_kid, set_kids, value_of, FlagRow, FocusHooks, OpSlot, TileFlag, View, MODES, MODE_LABELS,
    MOD_LABEL, SHIFT_LABEL,
};
use crate::widget_view::{widget_card, widget_event_label, ImageRenderCtx, WIDGET_REDRAW};

// ---- Constants (exact Go values) ----

/// Go `openWindow`: entries drawn when a session opens.
pub const OPEN_WINDOW: usize = 100;
/// Go `earlierStep`: entries each "Show N earlier" adds.
pub const EARLIER_STEP: usize = 200;

/// Go `allowLabel`.
pub fn allow_label() -> String {
    format!("Allow  {MOD_LABEL}Y")
}
/// Go `denyLabel`.
pub fn deny_label() -> String {
    format!("Deny  {SHIFT_LABEL}{MOD_LABEL}D")
}
/// Go `alwaysLabel`.
pub fn always_label() -> String {
    format!("Always  {SHIFT_LABEL}{MOD_LABEL}Y")
}
/// Go `projectLabel`.
pub const PROJECT_LABEL: &str = "Always in project";

/// Go `askW`.
pub const ASK_W: f64 = 680.0;
/// Go `askTextW`.
pub const ASK_TEXT_W: f64 = ASK_W - 40.0 - 14.0 - 56.0;
/// Go `noneSelected`.
pub const NONE_SELECTED: &str = "None selected";

const CMD_FONT: f64 = 12.0;
const CMD_LINE_H: f64 = 20.0;
const CMD_MAX_LINES: usize = 6;
const RULE_FONT: f64 = 11.0;
const RULE_LINE_H: f64 = 19.0;
const MONO_EM: f64 = 0.62;

// ---- Shared UI helpers ----

/// Go `oneLine(s)` (agent.go:1639): trims, cuts at the first newline with `" …"`,
/// and caps at 160 runes with `'…'`.
pub fn one_line(s: &str) -> String {
    let mut out = s.trim().to_string();
    if let Some(i) = out.find('\n') {
        out.truncate(i);
        out.push_str(" …");
    }
    let chars: Vec<char> = out.chars().collect();
    if chars.len() > 160 {
        out = chars[..160].iter().collect();
        out.push('…');
    }
    out
}

/// Go `menuChip(glyph, text, tip, items)`.
pub fn menu_chip(glyph: &str, text: &str, tip: &str, items: Vec<ContextItem>) -> Node {
    panel()
        .w(text_w(text, 11.0, false) + 30.0)
        .h(22.0)
        .bg("$panelAlt")
        .radius(5.0)
        .border("$edgeSoft", 1.0)
        .tip(tip)
        .pop_menu(items)
        .kids([
            icon(glyph, 11.0, "$inkFaint").anchor(A::new().left(7.0).center_y(0.0)),
            label(text)
                .font_size(11.0)
                .weight(550)
                .color("$inkDim")
                .single_line()
                .anchor(A::new().left(22.0).center_y(0.0)),
        ])
}

/// Go `hints` (wall.go).
pub fn hints(hs: &[(&str, &str)]) -> Node {
    let row = hstack().gap(12.0).align(Align::Center);
    for &(k, desc) in hs {
        row.add(
            hstack()
                .gap(5.0)
                .align(Align::Center)
                .kids([kbd(k), label(desc).font_size(11.0).color("$inkFaint")]),
        );
    }
    row
}

/// Go `elapsed` (tile.go).
pub fn elapsed(d: Duration) -> String {
    let ms = d.as_millis();
    let secs = ((ms + 500) / 1000) as u64;
    if secs < 60 {
        return format!("{secs}s");
    }
    if secs < 3600 {
        return format!("{}m {:02}s", secs / 60, secs % 60);
    }
    format!("{}h {:02}m", secs / 3600, (secs / 60) % 60)
}

/// Go `shortPath` (agent.go).
pub fn short_path(p: &str) -> String {
    let mut p = p.to_string();
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() && p.starts_with(&home) {
            p = format!("~{}", &p[home.len()..]);
        }
    }
    let sep = std::path::MAIN_SEPARATOR;
    let parts: Vec<&str> = p.split(sep).collect();
    if parts.len() > 4 {
        format!("…{sep}{}", parts[parts.len() - 3..].join(&sep.to_string()))
    } else {
        p
    }
}

/// Go `shortPathOn`.
pub fn short_path_on(on: &str, p: &str) -> String {
    if on.is_empty() {
        return short_path(p);
    }
    let parts: Vec<&str> = p.split('/').collect();
    if parts.len() > 4 {
        format!("…/{}", parts[parts.len() - 3..].join("/"))
    } else {
        p.to_string()
    }
}

/// Go `toolName`: a tool's name cut to fit the 58px name column.
pub fn tool_name(t: &str) -> String {
    let mut t = t;
    if t.starts_with("mcp__") {
        if let Some(i) = t.rfind("__") {
            if i > 4 {
                t = &t[i + 2..];
            }
        }
    }
    if text_w(t, 12.0, false) <= 58.0 {
        return t.to_string();
    }
    let mut r: Vec<char> = t.chars().collect();
    while r.len() > 2 && text_w(&(r.iter().collect::<String>() + "…"), 12.0, false) > 58.0 {
        r.pop();
    }
    r.iter().collect::<String>() + "…"
}

/// Go `effortChoices`: the effort menu's names and the checked index.
pub fn effort_choices(opts: &[String], effort: &str) -> (Vec<String>, usize) {
    if let Some(cur) = opts.iter().position(|o| o == effort) {
        return (opts.to_vec(), cur);
    }
    let mut names = vec!["Default".to_string()];
    names.extend(opts.iter().cloned());
    (names, 0)
}

/// Go `runStart`: moves `i` back to the first tool entry of the run it falls in.
pub fn run_start(is_tool: impl Fn(usize) -> bool, i: isize) -> usize {
    let mut i = i.max(0) as usize;
    while i > 0 && is_tool(i) && is_tool(i - 1) {
        i -= 1;
    }
    i
}

/// Go `startFeed`'s windows: where the open window starts and the `(lo, hi)` chunks that
/// "Show N earlier" adds, newest first.
pub fn feed_windows(n: usize, is_tool: impl Fn(usize) -> bool) -> (usize, Vec<(usize, usize)>) {
    let from = run_start(&is_tool, n as isize - OPEN_WINDOW as isize);
    let mut earlier = Vec::new();
    let mut hi = from;
    while hi > 0 {
        let lo = run_start(&is_tool, hi as isize - EARLIER_STEP as isize);
        earlier.push((lo, hi));
        hi = lo;
    }
    (from, earlier)
}

/// Go `drawMore`'s button label and tip.
pub fn more_label(from: usize, next_lo: usize) -> (String, String) {
    (format!("Show {} earlier", from - next_lo), format!("{from} earlier entries are not shown"))
}

/// Go `fold`'s head line: `"5 steps  ·  Read, Bash  ›"`.
pub fn fold_label(tools: &[String]) -> String {
    let mut seen = BTreeSet::new();
    let mut kinds = Vec::new();
    for t in tools {
        if seen.insert(t.as_str()) {
            kinds.push(t.as_str());
        }
    }
    format!("{} steps  ·  {}  ›", tools.len(), kinds.join(", "))
}

/// Go `showDetail`'s colour for one line of a tool's output.
pub fn detail_color(ln: &str, failed: bool) -> &'static str {
    if failed {
        "$stFail"
    } else if ln.starts_with('+') {
        "$stReady"
    } else if ln.starts_with('-') {
        "$stFail"
    } else {
        "$inkDim"
    }
}

/// Go `queuedNote`.
pub fn queued_note(st: State) -> &'static str {
    match st {
        State::Working | State::Starting => "Not delivered yet. It reaches the agent when this turn ends.",
        State::NeedsYou => "Not delivered yet. It reaches the agent when this turn ends, or with your next message.",
        State::Failed | State::Ended | State::Interrupted | State::Waiting => {
            "Not delivered yet. It goes with your next message, or press Send now."
        }
        _ => "Not delivered yet. It goes when you finish editing.",
    }
}

/// Go `plainTool`.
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

/// Go `shownCost`.
pub fn shown_cost(s: &Snapshot) -> String {
    if s.cost_unknown || s.cost <= 0.0 {
        String::new()
    } else {
        format!("${:.2}", s.cost)
    }
}

/// Go `ctxText`.
pub fn ctx_text(used: i64, window: i64) -> String {
    if used <= 0 || window <= 0 {
        return String::new();
    }
    let p = ((used as f64 / window as f64) * 100.0).round() as i64;
    format!("context {}%", p.clamp(0, 100))
}

/// Go `wrapCommand` (tile.go).
pub fn wrap_command(text: &str, cols: usize, limit: usize) -> (Vec<String>, bool) {
    let cols = cols.max(1);
    let mut lines = Vec::new();
    for para in expand_tabs(text).trim_end_matches('\n').split('\n') {
        let mut r: Vec<char> = para.chars().collect();
        while r.len() > cols {
            let mut cut = cols;
            for i in (cols / 2 + 1..=cols).rev() {
                if i < r.len() && r[i] == ' ' {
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
            last.truncate(cols - 1);
        }
        lines[limit - 1] = last.into_iter().collect::<String>() + "…";
        return (lines, true);
    }
    (lines, false)
}

/// Go `commandChip` + `fitCommand` (tile.go).
pub fn fit_command(cmd: &str, width: f64, all: bool) -> (Node, f64, bool) {
    let (chip, h, cut) = command_chip(cmd, width, all);
    if cut {
        let show_all_w = button_w("Show all") + 8.0;
        return command_chip(cmd, width - show_all_w, all);
    }
    (chip, h, cut)
}

fn command_chip(cmd: &str, width: f64, all: bool) -> (Node, f64, bool) {
    let limit = if all { 0 } else { CMD_MAX_LINES };
    let cols = (((width - 14.0) / (CMD_FONT * MONO_EM)) as isize).max(20) as usize;
    let (lines, cut) = wrap_command(cmd, cols, limit);
    let mut longest = 0.0f64;
    for l in &lines {
        longest = longest.max(text_w(l, CMD_FONT, true));
    }
    let h = lines.len() as f64 * CMD_LINE_H + 7.0;
    let chip = panel().w(longest + 18.0).h(h).bg("$codeBg").radius(5.0).kids([label(lines.join("\n"))
        .font_size(CMD_FONT)
        .mono()
        .color("$ink")
        .selectable()
        .wrap()
        .anchor(A::new().left(7.0).right(4.0).top(3.0))]);
    (chip, h, cut)
}

/// Go `alwaysRule` (tile.go).
pub fn always_rule(provider: &str, p: &Pending) -> String {
    let mut parts = Vec::new();
    for sg in &p.suggestions {
        let Some(m) = sg.as_object() else { continue };
        match m.get("type").and_then(Value::as_str).unwrap_or("") {
            "addRules" | "replaceRules" => {
                if let Some(rules) = m.get("rules").and_then(Value::as_array) {
                    for r in rules {
                        if let Some(rm) = r.as_object() {
                            let mut name = rm.get("toolName").and_then(Value::as_str).unwrap_or("").to_string();
                            if let Some(c) = rm.get("ruleContent").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                                name.push('(');
                                name.push_str(c);
                                name.push(')');
                            }
                            parts.push(name);
                        }
                    }
                }
            }
            "addDirectories" => {
                if let Some(dirs) = m.get("directories").and_then(Value::as_array) {
                    for d in dirs {
                        if let Some(s) = d.as_str() {
                            parts.push(format!("files in {s}"));
                        }
                    }
                }
            }
            "setMode" => {
                let mode = m.get("mode").and_then(Value::as_str).unwrap_or("");
                let lbl = MODES
                    .iter()
                    .position(|&x| x == mode)
                    .map(|i| MODE_LABELS[i])
                    .unwrap_or(mode);
                parts.push(format!("{lbl} mode"));
            }
            _ => {}
        }
    }
    if !parts.is_empty() {
        format!("Always allows {} this session", parts.join(", "))
    } else {
        format!("{} allows this again this session", provider_name(provider))
    }
}

/// Go `projectSettingsPath` (allow_project.go).
pub fn project_settings_path(m: &Meta) -> String {
    let base = if !m.repo.is_empty() { &m.repo } else { &m.cwd };
    Path::new(base).join(".claude").join("settings.local.json").to_string_lossy().into_owned()
}

/// Go `canAllowProject` (allow_project.go).
pub fn can_allow_project(m: &Meta, p: &Pending) -> bool {
    if !p.can_always || !m.host.is_empty() || m.cloud.is_some() || (!m.provider.is_empty() && m.provider != "claude") {
        return false;
    }
    for sg in &p.suggestions {
        let Some(obj) = sg.as_object() else { continue };
        match obj.get("type").and_then(Value::as_str).unwrap_or("") {
            "addRules" => {
                let b = obj.get("behavior").and_then(Value::as_str).unwrap_or("");
                if !b.is_empty() && b != "allow" {
                    continue;
                }
                if let Some(rules) = obj.get("rules").and_then(Value::as_array) {
                    if rules.iter().any(|r| r.get("toolName").and_then(Value::as_str).is_some_and(|s| !s.is_empty())) {
                        return true;
                    }
                }
            }
            "addDirectories" => {
                if let Some(dirs) = obj.get("directories").and_then(Value::as_array) {
                    if dirs.iter().any(|d| d.is_string()) {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// Go `agoLabel` (done.go).
pub fn ago_label(at: GoTime, now: GoTime) -> String {
    if at.is_zero() {
        return String::new();
    }
    let secs = now.0.signed_duration_since(at.0).num_seconds().max(0);
    if secs < 60 {
        "just now".into()
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86400 {
        format!("{}h ago", secs / 3600)
    } else if secs < 7 * 86400 {
        format!("{}d ago", secs / 86400)
    } else {
        at.0.format("%b %-d, %Y").to_string()
    }
}

fn user_index(es: &[Entry], i: usize) -> usize {
    es[..i].iter().filter(|e| e.kind == EntryKind::User).count()
}

fn diff_totals(ds: &[FileDiff]) -> (i64, i64) {
    ds.iter().fold((0, 0), |(a, d), f| (a + f.added, d + f.deleted))
}

fn diff_stat(added: i64, deleted: i64) -> String {
    let mut parts = Vec::new();
    if added > 0 {
        parts.push(format!("+{added}"));
    }
    if deleted > 0 {
        parts.push(format!("-{deleted}"));
    }
    parts.join(" ")
}

fn stat_spans(added: i64, deleted: i64) -> Vec<Span> {
    let mut out = Vec::new();
    if added > 0 {
        out.push(Span::new(format!("+{added}")).mono().color("$diffAdd"));
    }
    if added > 0 && deleted > 0 {
        out.push(Span::new(" ").mono());
    }
    if deleted > 0 {
        out.push(Span::new(format!("-{deleted}")).mono().color("$diffDel"));
    }
    out
}

// ---- Question form (Go askForm + optionCard) ----

/// Go `askForm`: the answers to one prompt's questions while the dialog is open.
#[derive(Clone, Debug, Default)]
pub struct AskForm {
    pub qs: Vec<Question>,
    pub sel: Vec<BTreeSet<String>>,
    pub text: Vec<String>,
    pub sent: bool,
}

impl AskForm {
    /// Go `newAskForm`.
    pub fn new(qs: Vec<Question>) -> AskForm {
        let n = qs.len();
        AskForm { qs, sel: vec![BTreeSet::new(); n], text: vec![String::new(); n], sent: false }
    }

    /// Go `pick`: an option card was clicked. Returns `true` when the typed answer for that
    /// question was dropped (Go `onClearText(qi)`), so the view clears its text field.
    pub fn pick(&mut self, qi: usize, label: &str) -> bool {
        let mut cleared = false;
        if !self.text[qi].is_empty() {
            self.text[qi].clear();
            cleared = true;
        }
        if self.qs[qi].multi_select {
            if !self.sel[qi].remove(label) {
                self.sel[qi].insert(label.to_string());
            }
        } else {
            self.sel[qi] = BTreeSet::from([label.to_string()]);
        }
        cleared
    }

    /// Go `typed`: the "Or type an answer" field changed.
    pub fn typed(&mut self, qi: usize, s: &str) {
        self.text[qi] = s.to_string();
        if !s.trim().is_empty() {
            self.sel[qi].clear();
        }
    }

    /// Go `picked`.
    pub fn picked(&self, qi: usize, label: &str) -> bool {
        self.sel[qi].contains(label)
    }

    /// Go `answer`: the typed text, else the picked labels in option order, else
    /// "None selected" for a multi-select question.
    pub fn answer(&self, qi: usize) -> String {
        let x = self.text[qi].trim();
        if !x.is_empty() {
            return x.to_string();
        }
        let sel: Vec<&str> = self.qs[qi]
            .options
            .iter()
            .filter(|o| self.sel[qi].contains(&o.label))
            .map(|o| o.label.as_str())
            .collect();
        if sel.is_empty() && self.qs[qi].multi_select {
            return NONE_SELECTED.to_string();
        }
        sel.join(", ")
    }

    /// Go `ready`: every question has an answer.
    pub fn ready(&self) -> bool {
        (0..self.qs.len()).all(|qi| !self.answer(qi).is_empty())
    }

    /// Go `submit`: the answers keyed by question text, once, when ready.
    pub fn submit(&mut self) -> Option<BTreeMap<String, String>> {
        if self.sent || !self.ready() {
            return None;
        }
        self.sent = true;
        Some(self.qs.iter().enumerate().map(|(qi, q)| (q.question.clone(), self.answer(qi))).collect())
    }
}

/// Go `newOptionCard`'s height for an option.
pub fn option_card_h(o: &QuestionOption) -> f64 {
    let mut h = 18.0 + wrap_lines(&o.label, 13.0, ASK_TEXT_W).len() as f64 * 19.0;
    if !o.description.is_empty() {
        h += 2.0 + wrap_lines(&o.description, 12.0, ASK_TEXT_W).len() as f64 * 17.0;
    }
    h
}

/// Go `ask`'s dialog height for a set of questions (before the 680 cap).
pub fn ask_height(qs: &[Question]) -> f64 {
    let mut h = 120.0;
    for (qi, q) in qs.iter().enumerate() {
        if qi > 0 {
            h += 18.0;
        }
        if !q.header.is_empty() {
            h += 24.0;
        }
        h += wrap_lines(&q.question, 14.0, ASK_TEXT_W + 40.0).len() as f64 * 20.0 + 10.0;
        for o in &q.options {
            h += option_card_h(o) + 10.0;
        }
        h += 40.0;
    }
    h
}

struct OptionCard {
    node: Node,
    bg: Node,
    mark: Node,
    label: String,
    multi: bool,
    h: f64,
}

impl OptionCard {
    fn new(o: &QuestionOption, multi: bool, open: impl Fn(&str) + 'static, on_pick: impl Fn() + 'static) -> Self {
        let h = option_card_h(o);
        let bg = panel().radius(8.0).bg("$panelAlt").border("$edgeSoft", 1.0).anchor(A::fill());
        let mark = icon("", 15.0, "$inkFaint").anchor(A::new().left(14.0).top(10.0));
        let text = vstack()
            .gap(2.0)
            .align(Align::Stretch)
            .anchor(A::new().left(40.0).right(14.0).top(9.0))
            .kids([label(&o.label).font_size(13.0).weight(600).wrap()]);
        if !o.description.is_empty() {
            text.add(
                link_text(text_spans(&o.description), open)
                    .click_through()
                    .font_size(12.0)
                    .color("$inkDim"),
            );
        }
        let node = panel().h(h).no_fade().kids([
            bg.clone(),
            mark.clone(),
            glass()
                .hover_fill("$hover")
                .anchor(A::fill())
                .on_pick(move |_, _, _| on_pick()),
            text,
        ]);
        let card = Self { node, bg, mark, label: o.label.clone(), multi, h };
        card.set(false);
        card
    }

    fn set(&self, on: bool) {
        let glyph = if self.multi { IC_SQUARE } else { IC_CIRCLE };
        if on {
            self.mark.set_text(IC_CHECK).set_color("$accent");
            self.bg.bg("$control").border("$accent", 1.0);
        } else {
            self.mark.set_text(glyph).set_color("$inkFaint");
            self.bg.bg("$panelAlt").border("$edgeSoft", 1.0);
        }
    }
}

// ---- Host interface connecting FocusView to ui-shell's root View ----

/// Callbacks and shared handles that `ui-shell`'s `View` supplies to `FocusView`.
pub struct UiHost {
    pub session: Option<Session>,
    pub root: Option<Node>,
    pub view: Weak<RefCell<View>>,
    pub browsers: Option<Arc<SessionBrowserHost>>,
    pub term_store: Rc<RefCell<TermStore>>,
    pub pending_ask_send: Rc<RefCell<Option<Option<Rc<dyn Fn()>>>>>,
    pub get_settings: Rc<dyn Fn() -> Settings>,
    pub show_dialog: Rc<dyn Fn(Node)>,
    pub close_dialog: Rc<dyn Fn()>,
    pub is_dialog_open: Rc<dyn Fn(&Node) -> bool>,
    pub set_ask_send: Rc<dyn Fn(Option<Rc<dyn Fn()>>)>,
    pub close_focus: Rc<dyn Fn()>,
    pub open_link: Rc<dyn Fn(&str)>,
    pub open_agent: Rc<dyn Fn(Arc<Agent>)>,
    pub open_changes_at: Rc<dyn Fn(Arc<Agent>, String)>,
    pub stage_session: Rc<dyn Fn(Arc<Agent>)>,
    pub open_pr_dialog: Rc<dyn Fn(Arc<Agent>, String)>,
    pub open_operator: Rc<dyn Fn(String)>,
    pub session_menu: Rc<dyn Fn(Arc<Agent>) -> Vec<ContextItem>>,
    pub large_paste: Rc<dyn Fn(Arc<Agent>, &str) -> String>,
    pub archive_session: Rc<dyn Fn(Arc<Agent>)>,
    pub confirm_end: Rc<dyn Fn(Arc<Agent>)>,
    pub confirm_remove: Rc<dyn Fn(Arc<Agent>)>,
    pub restore_look: Rc<dyn Fn()>,
    pub sync_menus: Rc<dyn Fn()>,
    pub pick_mode: Rc<dyn Fn(Arc<Agent>, String)>,
    pub load_files: Arc<dyn Fn(&Meta) -> Vec<String> + Send + Sync>,
    pub load_commands: Arc<dyn Fn(&Meta) -> Vec<SlashCmd> + Send + Sync>,
    pub load_allowed_modes: Arc<dyn Fn(&Meta) -> Option<Vec<String>> + Send + Sync>,
    pub render_markdown: Rc<dyn Fn(&Meta, &str) -> Vec<Span>>,
    pub send_images: Arc<dyn Fn(Arc<Agent>, String, Vec<Image>) + Send + Sync>,
    pub send_now_images: Arc<dyn Fn(Arc<Agent>, String, Vec<Image>) + Send + Sync>,
    pub clear_queued: Arc<dyn Fn(Arc<Agent>, i64) + Send + Sync>,
    pub begin_edit: Rc<dyn Fn(&Arc<Agent>, i64) -> Option<String>>,
    pub switch_edit: Rc<dyn Fn(&Arc<Agent>, i64, i64) -> Option<String>>,
    pub end_edit: Arc<dyn Fn(Arc<Agent>, i64, String, bool) + Send + Sync>,
    pub answer_pending: Arc<dyn Fn(Arc<Agent>, String, bool, bool, Option<BTreeMap<String, String>>) + Send + Sync>,
    pub allow_project: Arc<dyn Fn(Arc<Agent>, Arc<Pending>) -> Result<(), String> + Send + Sync>,
    pub answer_widget: Arc<dyn Fn(Arc<Agent>, String, WidgetAnswer) + Send + Sync>,
    pub interrupt: Rc<dyn Fn(Arc<Agent>)>,
    pub cancel_wait: Arc<dyn Fn(Arc<Agent>) + Send + Sync>,
    pub resume_now: Arc<dyn Fn(Arc<Agent>) + Send + Sync>,
    pub set_effort: Arc<dyn Fn(Arc<Agent>, String) + Send + Sync>,
    pub restore_checkpoint: Arc<dyn Fn(Arc<Agent>, usize, String) -> Result<(), String> + Send + Sync>,
    pub restore_archived: Arc<dyn Fn(Arc<Agent>) + Send + Sync>,
    pub send_to_original: Rc<dyn Fn(Arc<Agent>) -> Result<(), String>>,
}

impl Default for UiHost {
    fn default() -> Self {
        Self {
            session: None,
            root: None,
            view: Weak::new(),
            browsers: None,
            term_store: TermStore::new(),
            pending_ask_send: Rc::new(RefCell::new(None)),
            get_settings: Rc::new(Settings::defaults),
            show_dialog: Rc::new(|_| {}),
            close_dialog: Rc::new(|| {}),
            is_dialog_open: Rc::new(|_| false),
            set_ask_send: Rc::new(|_| {}),
            close_focus: Rc::new(|| {}),
            open_link: Rc::new(|_| {}),
            open_agent: Rc::new(|_| {}),
            open_changes_at: Rc::new(|_, _| {}),
            stage_session: Rc::new(|_| {}),
            open_pr_dialog: Rc::new(|_, _| {}),
            open_operator: Rc::new(|_| {}),
            session_menu: Rc::new(|_| Vec::new()),
            large_paste: Rc::new(|_, _| String::new()),
            archive_session: Rc::new(|_| {}),
            confirm_end: Rc::new(|_| {}),
            confirm_remove: Rc::new(|_| {}),
            restore_look: Rc::new(|| {}),
            sync_menus: Rc::new(|| {}),
            pick_mode: Rc::new(|_, _| {}),
            load_files: Arc::new(|_| Vec::new()),
            load_commands: Arc::new(|_| Vec::new()),
            load_allowed_modes: Arc::new(|_| None),
            render_markdown: Rc::new(|m, s| {
                if let Some(fl) = FileLinker::for_meta(m) {
                    fl.markdown(s)
                } else {
                    markdown_spans(s)
                }
            }),
            send_images: Arc::new(|a, text, imgs| a.deliver(&text, "", imgs)),
            send_now_images: Arc::new(|a, text, imgs| a.deliver(&text, "", imgs)),
            clear_queued: Arc::new(|a, id| {
                a.mu.lock().drop_queued(id);
                a.changed();
            }),
            begin_edit: Rc::new(|a, id| {
                let mut inner = a.mu.lock();
                let text = inner.queue.iter().find(|q| q.id == id)?.text.clone();
                inner.editing = id;
                Some(text)
            }),
            switch_edit: Rc::new(|a, _old, new_id| {
                let mut inner = a.mu.lock();
                let text = inner.queue.iter().find(|q| q.id == new_id)?.text.clone();
                inner.editing = new_id;
                Some(text)
            }),
            end_edit: Arc::new(|a, id, text, save| {
                {
                    let mut inner = a.mu.lock();
                    if inner.editing == id {
                        inner.editing = 0;
                    }
                    if save {
                        if let Some(q) = inner.queue.iter_mut().find(|q| q.id == id) {
                            q.text = text;
                        }
                    }
                }
                a.changed();
            }),
            answer_pending: Arc::new(|a, req_id, allow, always, answers| {
                let pending = {
                    let mut inner = a.mu.lock();
                    inner
                        .pending
                        .iter()
                        .position(|p| p.req_id == req_id)
                        .map(|i| inner.pending.remove(i))
                };
                if let Some(p) = pending {
                    a.drv().answer(&a, &p, allow, always, &answers.unwrap_or_default(), "");
                    a.changed();
                }
            }),
            allow_project: Arc::new(|_, _| Err("project rule saver not installed".into())),
            answer_widget: Arc::new(|a, id, ans| {
                a.answer_widget(
                    &id,
                    sb_core::widget_agent::Answer {
                        clicked: ans.clicked,
                        values: ans.values.into_iter().collect(),
                    },
                );
            }),
            interrupt: Rc::new(|a| a.drv().interrupt(&a)),
            cancel_wait: Arc::new(|a| {
                {
                    let mut inner = a.mu.lock();
                    if inner.state == State::Waiting {
                        inner.state = State::Done;
                        inner.meta.resume_at = GoTime::zero();
                    }
                }
                a.changed();
            }),
            resume_now: Arc::new(|_| {}),
            set_effort: Arc::new(|a, eff| a.drv().set_effort(&a, &eff)),
            restore_checkpoint: Arc::new(|_, _, _| Err("checkpoint restore not installed".into())),
            restore_archived: Arc::new(|_| {}),
            send_to_original: Rc::new(|_| Err("talk send not installed".into())),
        }
    }
}

impl UiHost {
    /// Builds a `UiHost` wired into a live `View`.
    pub fn from_view(v: &View) -> Rc<Self> {
        let mut h = Self::default();
        h.session = v.s.clone();
        h.root = v.root.clone();
        h.view = v.weak();
        if let Some(ts) = v.terms.get::<TermStore>(&0) {
            h.term_store = ts;
        }
        let weak = v.weak();
        let sess = v.s.clone();
        let hub = v.hub.clone();
        let pending_ask = h.pending_ask_send.clone();
        let initial_set = v.set.clone();
        // Run a View mutation immediately if View is not currently borrowed, otherwise defer
        // onto the session thread so re-entrant calls from View hotkeys/hooks never panic.
        fn run_view_mut(
            weak: &Weak<RefCell<View>>,
            sess: &Option<Session>,
            f: impl FnOnce(&mut View) + 'static,
        ) {
            if let Some(vr) = weak.upgrade() {
                if let Ok(mut v) = vr.try_borrow_mut() {
                    f(&mut v);
                } else if let Some(s) = sess {
                    let w = weak.clone();
                    s.update(move || {
                        if let Some(vr) = w.upgrade() {
                            f(&mut vr.borrow_mut());
                        }
                    });
                }
            }
        }
        fn run_view_ref(
            weak: &Weak<RefCell<View>>,
            sess: &Option<Session>,
            f: impl FnOnce(&View) + 'static,
        ) {
            if let Some(vr) = weak.upgrade() {
                if let Ok(v) = vr.try_borrow() {
                    f(&v);
                } else if let Some(s) = sess {
                    let w = weak.clone();
                    s.update(move || {
                        if let Some(vr) = w.upgrade() {
                            f(&vr.borrow());
                        }
                    });
                }
            }
        }
        h.get_settings = Rc::new({
            let weak = weak.clone();
            let hub = hub.clone();
            move || {
                weak.upgrade()
                    .and_then(|vr| vr.try_borrow().ok().map(|v| v.set.clone()))
                    .unwrap_or_else(|| {
                        let s = hub.settings();
                        if s.theme.is_empty() { initial_set.clone() } else { s }
                    })
            }
        });
        h.show_dialog = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move |d| run_view_mut(&weak, &sess, move |v| v.show_dialog(d))
        });
        h.close_dialog = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move || run_view_mut(&weak, &sess, View::close_dialog)
        });
        h.is_dialog_open = Rc::new({
            let weak = weak.clone();
            move |d| {
                weak.upgrade()
                    .and_then(|vr| vr.try_borrow().ok().map(|v| v.dialog.as_ref() == Some(d)))
                    .unwrap_or(false)
            }
        });
        h.set_ask_send = Rc::new({
            let weak = weak.clone();
            let pending_ask = pending_ask.clone();
            move |cb| {
                if let Some(vr) = weak.upgrade() {
                    if let Ok(mut v) = vr.try_borrow_mut() {
                        v.ask_send = cb;
                        *pending_ask.borrow_mut() = None;
                    } else {
                        *pending_ask.borrow_mut() = Some(cb);
                    }
                }
            }
        });
        h.close_focus = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move || run_view_mut(&weak, &sess, View::close_focus)
        });
        h.open_link = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move |raw| {
                let raw = raw.to_string();
                run_view_ref(&weak, &sess, move |v| v.open_link(&raw));
            }
        });
        h.open_agent = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move |a| {
                run_view_mut(&weak, &sess, move |v| {
                    if let Some(w) = v.hooks.wall.clone() {
                        w.select_agent(v, &a);
                    }
                    v.open_focus(&a);
                });
            }
        });
        h.open_changes_at = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move |orig, path| {
                if let Some(vr) = weak.upgrade() {
                    if let Ok(mut v) = vr.try_borrow_mut() {
                        if let Some(w) = v.hooks.wall.clone() {
                            w.select_agent(&mut v, &orig);
                        }
                        v.show_focus(&orig);
                        let chg = v.focus.get::<FocusView>().and_then(|fv| fv.borrow().chg.clone());
                        drop(v);
                        if let Some(chg) = chg {
                            ChangesPane::open_at(&chg, &path);
                        }
                    } else if let Some(s) = &sess {
                        let w = weak.clone();
                        s.update(move || {
                            if let Some(vr) = w.upgrade() {
                                let chg = {
                                    let mut v = vr.borrow_mut();
                                    if let Some(wh) = v.hooks.wall.clone() {
                                        wh.select_agent(&mut v, &orig);
                                    }
                                    v.show_focus(&orig);
                                    v.focus.get::<FocusView>().and_then(|fv| fv.borrow().chg.clone())
                                };
                                if let Some(chg) = chg {
                                    ChangesPane::open_at(&chg, &path);
                                }
                            }
                        });
                    }
                }
            }
        });
        h.stage_session = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move |a| run_view_mut(&weak, &sess, move |v| v.stage_session(&a))
        });
        h.open_pr_dialog = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move |a, cli| run_view_mut(&weak, &sess, move |v| v.open_pr_dialog(&a, &cli))
        });
        h.open_operator = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move |id| run_view_mut(&weak, &sess, move |v| v.open_operator(&id))
        });
        h.large_paste = Rc::new({
            let weak = weak.clone();
            move |a, text| {
                if let Some(vr) = weak.upgrade() {
                    if let Ok(mut v) = vr.try_borrow_mut() {
                        return v.large_paste(&a, text);
                    }
                }
                String::new()
            }
        });
        h.archive_session = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move |a| run_view_mut(&weak, &sess, move |v| v.archive_session(&a))
        });
        h.confirm_end = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move |a| {
                run_view_mut(&weak, &sess, move |v| {
                    if let Some(w) = v.hooks.wall.clone() {
                        w.confirm_end(v, &a);
                    }
                });
            }
        });
        h.confirm_remove = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move |a| {
                run_view_mut(&weak, &sess, move |v| {
                    if let Some(w) = v.hooks.wall.clone() {
                        w.confirm_remove(v, &a);
                    }
                });
            }
        });
        h.restore_look = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move || run_view_ref(&weak, &sess, View::restore_look)
        });
        h.sync_menus = Rc::new({
            let weak = weak.clone();
            let sess = sess.clone();
            move || run_view_mut(&weak, &sess, View::sync_menus)
        });
        h.session_menu = Rc::new({
            let weak = weak.clone();
            move |a| {
                weak.upgrade()
                    .and_then(|vr| {
                        let v = vr.try_borrow().ok()?;
                        v.hooks.wall.clone().map(|w| w.session_menu(&v, &a))
                    })
                    .unwrap_or_default()
            }
        });
        h.pick_mode = Rc::new({
            let hub = hub.clone();
            move |a, mode| {
                let h = hub.clone();
                std::thread::spawn(move || {
                    a.drv().set_mode(&a, &mode);
                    h.save();
                });
            }
        });
        h.load_files = Arc::new(|m| {
            let dir = if !m.worktree.is_empty() { &m.worktree } else { &m.cwd };
            if dir.is_empty() {
                Vec::new()
            } else {
                sb_repo::Direct::default().files(dir)
            }
        });
        h.load_commands = Arc::new({
            let hub = hub.clone();
            move |m| hub.commands(&m.host, &m.account, &m.provider, &m.cwd)
        });
        h.load_allowed_modes = Arc::new({
            let hub = hub.clone();
            move |m| {
                let modes = hub.allowed_modes(&m.host, &m.cwd, &m.repo);
                if modes.is_empty() { None } else { Some(modes) }
            }
        });
        h.resume_now = Arc::new({
            let hub = hub.clone();
            move |a| {
                {
                    let mut inner = a.mu.lock();
                    if inner.state == State::Waiting {
                        inner.state = State::Done;
                        inner.meta.resume_at = GoTime::zero();
                    }
                }
                a.changed();
                hub.resume(&[a]);
            }
        });
        h.restore_archived = Arc::new({
            let hub = hub.clone();
            move |a| {
                let _ = crate::changes_view::archive::hub_restore(&hub, &a);
            }
        });
        h.send_to_original = Rc::new({
            let hub = hub.clone();
            move |a| send_to_original(&hub, &a)
        });
        Rc::new(h)
    }

    /// Flushes any `ask_send` update deferred while `View` was mutably borrowed.
    pub fn flush_pending(&self, v: &mut View) {
        if let Some(cb) = self.pending_ask_send.borrow_mut().take() {
            v.ask_send = cb;
        }
    }

    /// Schedules `f` to run on the session thread after `d` (or drops if headless).
    pub fn later(ui: &Rc<UiHost>, d: Duration, f: impl FnOnce() + 'static) {
        let Some(s) = &ui.session else {
            return;
        };
        let pinned = s.pin(RefCell::new(Some(Box::new(f) as Box<dyn FnOnce()>)));
        let timer = sb_core::signal::Timer::after(d, move || {
            pinned.update(|cell| {
                if let Some(cb) = cell.borrow_mut().take() {
                    cb();
                }
            });
        });
        std::mem::forget(timer);
    }
}

// ---- FocusView structures ----

struct ToolRun {
    node: Node,
    head: Node,
    head_l: Node,
    body: Node,
    tools: Vec<String>,
    failed: bool,
    folded: bool,
}

#[derive(Default)]
struct Shown {
    rev: i64,
    gutter: Option<Node>,
    body: Option<Node>,
    mark: Option<StateMark>,
    timer: Option<Node>,
    start: GoTime,
    end: GoTime,
    detail: Option<Node>,
    open: bool,
    is_diff: bool,
    run: Option<Rc<RefCell<ToolRun>>>,
    wid: String,
    drawn: Option<Instant>,
    due: bool,
}

impl Shown {
    fn built(&self) -> bool {
        self.body.is_some()
    }

    fn tick_timer(&self) {
        let Some(timer) = &self.timer else { return };
        if self.start.is_zero() {
            return;
        }
        if self.end.is_zero() {
            let d = clock::now().0.signed_duration_since(self.start.0).to_std().unwrap_or(Duration::ZERO);
            timer.set_text(elapsed(d));
        } else {
            let d = self.end.0.signed_duration_since(self.start.0).to_std().unwrap_or(Duration::ZERO);
            if d >= Duration::from_secs(3) {
                timer.set_text(elapsed(d));
            } else {
                timer.set_text("");
            }
        }
    }
}

struct UserRow {
    row: Node,
    text: String,
    n: usize,
    done: bool,
}

struct Chunk {
    node: Node,
    lo: usize,
    hi: usize,
}

struct WorkTimer {
    start: GoTime,
    label: Node,
}

/// Go `focusView`: complete focused session view.
pub struct FocusView {
    pub hub: Arc<Hub>,
    pub agent: Arc<Agent>,
    pub ui: Rc<UiHost>,

    pub node: Node,
    pub top: Option<Node>,
    pub head: Option<Node>,
    pub row: Option<Node>,
    pub title_row: Option<Node>,
    pub ends: Option<Node>,
    pub back: Option<Node>,
    pub title: Node,
    pub state_l: Node,
    pub state_box: Node,
    pub sub: Node,
    pub feed: Node,
    pub more: Node,
    pub list: Node,
    pub scroll: Node,
    pub pend: Node,
    pub card: Node,
    pub work: Node,
    pub activity: Node,
    pub clock_l: Node,
    pub status_bar: Node,
    pub bar: Option<Node>,
    pub composer: Node,
    pub note: Node,
    pub note_bar: Node,
    pub mode_box: Node,
    pub agent_chip: Node,
    pub effort_box: Node,
    pub mem: Node,
    pub find_box: Node,
    pub chg_chip: Node,
    pub finish_chip: Node,
    pub icon: StateMark,
    pub op: OpSlot,
    pub flags: FlagRow,
    pub tray: Rc<RefCell<Tray>>,
    pub mention: Rc<RefCell<Mentions>>,
    pub chg: Option<ChangesPaneRef>,
    pub term: Option<Rc<RefCell<TermPane>>>,
    pub web: Option<Rc<RefCell<BrowserPane>>>,
    pub subv: Option<Rc<RefCell<SubView>>>,
    pub host: Option<Rc<RefCell<SubView>>>,
    pub finish_cli: String,
    pub viewing: bool,
    mem_key: String,
    mem_open: bool,
    mem_list: Vec<sb_opmem::Entry>,

    top_w: f64,
    title_text: String,
    state_text: String,
    mode_key: String,
    agent_key: String,
    allowed_modes: Option<Vec<String>>,
    shown: Vec<Shown>,
    from: usize,
    earlier: Vec<Chunk>,
    opened: bool,
    run: Option<Rc<RefCell<ToolRun>>>,
    state: Option<State>,
    pend_key: String,
    asked: String,
    ask_dlg: Option<Node>,
    turn_from: GoTime,
    cost: String,
    asks: Vec<UserRow>,
    ctx_used: i64,
    ctx_window: i64,
    activity_fx: Glint,
    cleared: i64,
    queued_key: String,
    editing: i64,
    work_key: String,
    work_timers: Vec<WorkTimer>,
    work_steps: Vec<Node>,
    state_hit: bool,
    pub subs_ok: bool,
    pub cmd_cut: bool,
    expanded: String,
    pub archived: bool,
}

impl FocusView {
    /// Creates a shadow (read-only transcript-only) `FocusView` for a sub-agent inside `SubView`.
    pub fn new_shadow(hub: Arc<Hub>, agent: Arc<Agent>, ui: Rc<UiHost>) -> Rc<RefCell<Self>> {
        let set = (ui.get_settings)();
        let feed = vstack().pad(28.0).align(Align::Stretch);
        let composer = textarea("");
        let mention = Mentions::new(composer.clone(), MentionSources::default());
        let tray = Tray::new("$panel");
        let activity = label("");
        Rc::new(RefCell::new(Self {
            hub,
            agent,
            ui,
            node: panel(),
            top: None,
            head: None,
            row: None,
            title_row: None,
            ends: None,
            back: None,
            title: label(""),
            state_l: label(""),
            state_box: panel(),
            sub: label(""),
            feed,
            more: vstack(),
            list: vstack().gap(16.0).align(Align::Stretch),
            scroll: scroll(),
            pend: vstack(),
            card: panel(),
            work: panel(),
            activity: activity.clone(),
            clock_l: label(""),
            status_bar: panel(),
            bar: None,
            composer,
            note: label(""),
            note_bar: panel(),
            mode_box: panel(),
            agent_chip: panel(),
            effort_box: panel(),
            mem: panel(),
            find_box: panel(),
            chg_chip: panel().w(0.0).h(28.0),
            finish_chip: panel().w(0.0).h(28.0),
            icon: StateMark::new(&set, None, IC_PAUSE, 16.0, "$stIdle"),
            op: OpSlot::new(12.0, 20),
            flags: FlagRow::new(),
            tray,
            mention,
            chg: None,
            term: None,
            web: None,
            subv: None,
            host: None,
            finish_cli: String::new(),
            viewing: false,
            mem_key: String::new(),
            mem_open: false,
            mem_list: Vec::new(),
            top_w: 0.0,
            title_text: String::new(),
            state_text: String::new(),
            mode_key: String::new(),
            agent_key: String::new(),
            allowed_modes: None,
            shown: Vec::new(),
            from: 0,
            earlier: Vec::new(),
            opened: false,
            run: None,
            state: None,
            pend_key: String::new(),
            asked: String::new(),
            ask_dlg: None,
            turn_from: GoTime::zero(),
            cost: String::new(),
            asks: Vec::new(),
            ctx_used: 0,
            ctx_window: 0,
            activity_fx: Glint::new(activity),
            cleared: 0,
            queued_key: String::new(),
            editing: 0,
            work_key: String::new(),
            work_timers: Vec::new(),
            work_steps: Vec::new(),
            state_hit: false,
            subs_ok: true,
            cmd_cut: false,
            expanded: String::new(),
            archived: false,
        }))
    }

    /// Go `newFocusView` / `build()`: creates and builds a live `FocusView` for `agent`.
    pub fn new(hub: Arc<Hub>, agent: Arc<Agent>, ui: Rc<UiHost>) -> Rc<RefCell<Self>> {
        let archived = hub.mu.lock().archived.iter().any(|x| Arc::ptr_eq(x, &agent));
        let snap = agent.snapshot();
        let set = (ui.get_settings)();

        let title = label("").font_size(15.0).weight(650);
        let state_l = label("").font_size(12.0).weight(550).anchor(A::new().left(0.0).center_y(0.0));
        let state_box = panel().h(18.0).kids([state_l.clone()]);
        let sub = label("").font_size(12.0).color("$inkFaint");
        let mode_box = panel().h(22.0);
        let icon_mark = StateMark::new(&set, None, state_icon(snap.state), 16.0, "$stWork");
        let agent_chip = panel().h(20.0);
        let effort_box = panel().h(22.0);
        let chg_chip = panel().h(28.0).w(0.0);
        let finish_chip = panel().h(28.0).w(0.0).clips().radius(7.0).bg("$panelAlt").border("$edgeSoft", 1.0);
        let mem = panel().dock(Dock::Top).h(0.0).bg("$panelAlt").clips();
        let find_box = panel().dock(Dock::Top).h(0.0).clips();

        let feed = vstack().pad(28.0).align(Align::Stretch);
        let more = vstack().align(Align::Stretch);
        let list = vstack().gap(16.0).align(Align::Stretch);
        let pend = vstack().gap(16.0).align(Align::Stretch);
        let scroll_n = scroll().stick_bottom().no_fade().kids([vstack()
            .align(Align::Stretch)
            .anchor(A::new().left(0.0).right(0.0).top(0.0))
            .kids([feed.clone(), pend.clone()])]);

        let card = panel().dock(Dock::Bottom).h(0.0).bg("$needBg").clips();
        let work = panel().dock(Dock::Bottom).h(0.0).bg("$panelAlt").clips();
        let activity = label("").font_size(12.0).mono().color("$inkDim").anchor(A::new().left(0.0).right(0.0).center_y(0.0));
        let clock_l = label("").font_size(12.0).color("$inkFaint");
        let act_box = panel().fill(1.0).h(30.0).clips().kids([activity.clone()]);
        let status_bar = panel().dock(Dock::Bottom).h(30.0).bg("$panelAlt").clips().kids([hstack()
            .gap(20.0)
            .align(Align::Center)
            .anchor(A::new().left(24.0).right(24.0).center_y(0.0))
            .kids([
                act_box,
                hints(&[("Esc", "leave the message box"), ("J K", "switch"), ("Esc Esc", "all sessions")]),
                clock_l.clone(),
            ])]);

        let draft = hub.draft(&agent);
        let hint_str = Self::hint_for(&hub, &agent, &snap.meta);
        let composer = textarea(&draft.text)
            .placeholder(hint_str)
            .rows(2)
            .max_rows(4)
            .enter_sends()
            .anchor(A::new().left(20.0).right(120.0).top(14.0).bottom(14.0));

        let meta_for_mentions = snap.meta.clone();
        let mention = Mentions::new(
            composer.clone(),
            MentionSources {
                load_files: {
                    let load = ui.load_files.clone();
                    let m = meta_for_mentions.clone();
                    Arc::new(move || load(&m))
                },
                load_commands: {
                    let load = ui.load_commands.clone();
                    let m = meta_for_mentions;
                    Arc::new(move || load(&m))
                },
            },
        );
        let tray = Tray::new("$panel");
        tray.borrow_mut().imgs = draft.images;
        Tray::draw(&tray);

        let note = label("")
            .font_size(12.0)
            .color("$stNeed")
            .anchor(A::new().left(24.0).right(24.0).center_y(0.0));
        let note_bar = panel().dock(Dock::Bottom).h(0.0).bg("$panel").clips().kids([note.clone()]);

        let op = OpSlot::new(12.0, 20);
        let flags = FlagRow::new();
        let title_row = op_slot_after(&op, title.clone());
        let row = hstack()
            .gap(HEAD_ROW_GAP)
            .align(Align::Center)
            .kids([
                icon_mark.box_.clone(),
                title_row.clone(),
                agent_chip.clone(),
                state_box.clone(),
                flags.box_.clone(),
            ]);
        let head = vstack()
            .gap(3.0)
            .clips()
            .context((ui.session_menu)(agent.clone()))
            .kids([row.clone(), sub.clone()]);
        let back = hstack()
            .gap(8.0)
            .align(Align::Center)
            .anchor(A::new().left(HEAD_EDGE).center_y(0.0))
            .kids([icon_button(IC_BACK, "All sessions (Esc)", {
                let close = ui.close_focus.clone();
                move || close()
            })]);

        let node = panel().bg("$bg").anchor(A::fill());
        let fv = Rc::new(RefCell::new(Self {
            hub: hub.clone(),
            agent: agent.clone(),
            ui: ui.clone(),
            node: node.clone(),
            top: None,
            head: Some(head.clone()),
            row: Some(row),
            title_row: Some(title_row),
            ends: None,
            back: Some(back.clone()),
            title,
            state_l,
            state_box,
            sub,
            feed,
            more,
            list,
            scroll: scroll_n.clone(),
            pend,
            card: card.clone(),
            work: work.clone(),
            activity: activity.clone(),
            clock_l,
            status_bar: status_bar.clone(),
            bar: None,
            composer: composer.clone(),
            note,
            note_bar: note_bar.clone(),
            mode_box,
            agent_chip,
            effort_box,
            mem: mem.clone(),
            find_box: find_box.clone(),
            chg_chip,
            finish_chip,
            icon: icon_mark,
            op,
            flags,
            tray: tray.clone(),
            mention: mention.clone(),
            chg: None,
            term: None,
            web: None,
            subv: None,
            host: None,
            finish_cli: String::new(),
            viewing: false,
            mem_key: String::new(),
            mem_open: false,
            mem_list: Vec::new(),
            top_w: 0.0,
            title_text: String::new(),
            state_text: String::new(),
            mode_key: String::new(),
            agent_key: String::new(),
            allowed_modes: None,
            shown: Vec::new(),
            from: 0,
            earlier: Vec::new(),
            opened: false,
            run: None,
            state: None,
            pend_key: String::new(),
            asked: String::new(),
            ask_dlg: None,
            turn_from: GoTime::zero(),
            cost: String::new(),
            asks: Vec::new(),
            ctx_used: 0,
            ctx_window: 0,
            activity_fx: Glint::new(activity),
            cleared: 0,
            queued_key: String::new(),
            editing: 0,
            work_key: String::new(),
            work_timers: Vec::new(),
            work_steps: Vec::new(),
            state_hit: false,
            subs_ok: subs_viewable_meta(&snap.meta),
            cmd_cut: false,
            expanded: String::new(),
            archived,
        }));

        // Wire changes, term & browser panes.
        let chg = ChangesPane::new(ChangesHost {
            a: agent.clone(),
            hub: hub.clone(),
            view: ui.view.clone(),
            host_node: node.clone(),
            fit_head: Some(Rc::new({
                let fv = Rc::downgrade(&fv);
                move || {
                    if let Some(fv) = fv.upgrade() {
                        if let Ok(mut f) = fv.try_borrow_mut() {
                            f.fit_head();
                        }
                    }
                }
            })),
            close_term: Some(Rc::new({
                let fv = Rc::downgrade(&fv);
                move || {
                    if let Some(fv) = fv.upgrade() {
                        let (t, w) = {
                            let f = fv.borrow();
                            (f.term.clone(), f.web.clone())
                        };
                        if let Some(t) = t {
                            TermPane::close(&t);
                        }
                        if let Some(w) = w {
                            BrowserPane::close(&w);
                        }
                    }
                }
            })),
            dismiss_note: Some(Rc::new({
                let a = agent.clone();
                let fv = Rc::downgrade(&fv);
                move |id| {
                    crate::notes_view::dismiss_note(&a, id);
                    if let Some(fv) = fv.upgrade() {
                        if let Some(p) = fv.borrow().chg.clone() {
                            ChangesPane::render(&p);
                        }
                    }
                }
            })),
            open_link: Some(ui.open_link.clone()),
            stage_session: Some(Rc::new({
                let stage = ui.stage_session.clone();
                let a = agent.clone();
                move || stage(a.clone())
            })),
            hunk_actions: Some(Rc::new({
                let fv = Rc::downgrade(&fv);
                move |fd, i| {
                    let Some(fv) = fv.upgrade() else {
                        return Vec::new();
                    };
                    if i >= fd.lines.len() || fd.lines[i].kind != b'@' {
                        return Vec::new();
                    }
                    let end = i + hunk_at(&fd.lines, i).len().saturating_sub(1);
                    FocusView::talk_actions(&fv, &fd.path, &fd.lines, i, end)
                }
            })),
            on_selected: Some(Rc::new({
                let fv = Rc::downgrade(&fv);
                move |path, lines| {
                    let Some(fv) = fv.upgrade() else { return };
                    let Some(p) = fv.borrow().chg.clone() else { return };
                    let Some(sel_bar) = p.borrow().sel_bar.clone() else { return };
                    let count = lines.len();
                    let fv_d = fv.clone();
                    let path_d = path.to_string();
                    let lines_d = lines;
                    let p_clr = p.clone();
                    populate_selection_bar(
                        &sel_bar,
                        count,
                        move || {
                            if let Some(dv) = p_clr.borrow().dv.clone() {
                                dv.borrow_mut().clear_selection();
                            }
                            FocusView::discuss(&fv_d, path_d.clone(), lines_d.clone());
                        },
                        move || {
                            if let Some(dv) = p.borrow().dv.clone() {
                                dv.borrow_mut().clear_selection();
                            }
                        },
                    );
                }
            })),
        });
        let chg_chip_node = chg.borrow().chip.clone();

        let term = TermPane::new(
            hub.clone(),
            agent.clone(),
            ui.term_store.clone(),
            ui.session.clone(),
            ui.get_settings.clone(),
            Some(Rc::new({
                let fv = fv.clone();
                move || {
                    let (w, c) = {
                        let f = fv.borrow();
                        (f.web.clone(), f.chg.clone())
                    };
                    if let Some(w) = w {
                        BrowserPane::close(&w);
                    }
                    if let Some(c) = c {
                        c.borrow_mut().close();
                    }
                }
            })),
            Some(ui.restore_look.clone()),
            Some(ui.sync_menus.clone()),
        );
        term.borrow_mut().set_host_node(node.clone());
        let web = BrowserPane::new(
            hub.clone(),
            agent.clone(),
            ui.browsers.clone(),
            Some(Rc::new({
                let fv = fv.clone();
                move || fv.borrow_mut().fit_head()
            })),
            Some(Rc::new({
                let fv = fv.clone();
                move || {
                    let (t, c) = {
                        let f = fv.borrow();
                        (f.term.clone(), f.chg.clone())
                    };
                    if let Some(t) = t {
                        TermPane::close(&t);
                    }
                    if let Some(c) = c {
                        c.borrow_mut().close();
                    }
                }
            })),
        );
        web.borrow_mut().set_host_node(node.clone());
        {
            let mut f = fv.borrow_mut();
            f.chg_chip = chg_chip_node;
            f.chg = Some(chg);
            f.term = Some(term);
            f.web = Some(web);
        }

        let ends_kids = FocusView::head_ends(&fv, &snap);
        let ends = hstack()
            .gap(HEAD_END_GAP)
            .align(Align::Center)
            .anchor(A::new().right(HEAD_EDGE).center_y(0.0))
            .kids(ends_kids);
        let top = panel().dock(Dock::Top).h(56.0).bg("$titlebar").kids([back, head, ends.clone()]);
        {
            let mut f = fv.borrow_mut();
            f.ends = Some(ends);
            f.top = Some(top.clone());
        }

        // Composer callbacks.
        {
            let fv_in = fv.clone();
            composer.on_input(move |s| {
                let (mention, session) = {
                    let f = fv_in.borrow();
                    f.say("");
                    (f.mention.clone(), f.ui.session.clone())
                };
                Mentions::input(&mention, session.as_ref(), s);
                fv_in.borrow().keep_draft();
            });
        }
        {
            let mention = mention.clone();
            composer.on_tab(move |shift, val, caret| Mentions::tab(&mention, shift, val, caret as isize));
        }
        {
            let fv_sub = fv.clone();
            composer.on_submit(move |s| FocusView::submit(&fv_sub, s));
        }
        {
            let paste = ui.large_paste.clone();
            let a = agent.clone();
            composer.on_large_paste(move |s| paste(a.clone(), s));
        }
        {
            let fv_tr = fv.clone();
            tray.borrow_mut().on_change = Some(Rc::new(move || fv_tr.borrow().keep_draft()));
        }

        let compose = if archived {
            panel().dock(Dock::Bottom).h(56.0).bg("$panel").kids([label(
                "This session is archived. Restore it to send it a message.",
            )
            .font_size(13.0)
            .color("$inkDim")
            .anchor(A::new().left(24.0).right(24.0).center_y(0.0))])
        } else {
            let fv_send = fv.clone();
            let comp_ref = composer.clone();
            let c = panel().dock(Dock::Bottom).h(81.0).bg("$panel").kids([
                composer.clone(),
                button("Send")
                    .primary()
                    .w(84.0)
                    .anchor(A::new().right(20.0).center_y(0.0))
                    .on_click(move || FocusView::send(&fv_send, &value_of(&comp_ref))),
            ]);
            let c2 = c.clone();
            composer.on_height(move |h| {
                c2.h(h + 28.0);
            });
            c
        };

        let dock = dock_panel().anchor(A::fill()).kids([
            top,
            panel().dock(Dock::Top).h(1.0).bg("$edgeSoft"),
            mem,
            find_box,
            compose,
            tray.borrow().box_node.clone(),
            mention.borrow().panel.clone(),
            note_bar,
            panel().dock(Dock::Bottom).h(1.0).bg("$edgeSoft"),
            status_bar,
            work,
            card,
            scroll_n,
        ]);
        node.add(dock);

        {
            let mut f = fv.borrow_mut();
            f.show_mode(&snap.meta.mode);
            f.show_agent(&snap);
            f.fit_head();
        }
        FocusView::load_allowed_modes(&fv);
        FocusView::update(&fv, &snap);
        FocusView::measure_head(&fv);
        fv
    }

    fn name_str(&self) -> &'static str {
        if Arc::ptr_eq(&self.agent, &self.hub.dispatcher) {
            "Dispatcher"
        } else {
            provider_name(&self.agent.snapshot().meta.provider)
        }
    }

    fn hint_for(hub: &Hub, agent: &Arc<Agent>, meta: &Meta) -> String {
        let name = if Arc::ptr_eq(agent, &hub.dispatcher) {
            "Dispatcher"
        } else {
            provider_name(&meta.provider)
        };
        if provider_or_claude(&meta.provider) == "claude" {
            format!("Message {name}, / for commands and skills, @ for a file")
        } else {
            format!("Message {name}, @ for a file")
        }
    }

    fn head_ends(this: &Rc<RefCell<Self>>, snap: &Snapshot) -> Vec<Node> {
        let f = this.borrow();
        let a = f.agent.clone();
        if f.archived {
            let restore = f.ui.restore_archived.clone();
            let remove = f.ui.confirm_remove.clone();
            let a1 = a.clone();
            let a2 = a;
            return vec![
                f.chg_chip.clone(),
                button("Restore")
                    .primary()
                    .w(label_w("Restore", 13.0, 600) + 32.0)
                    .tip("Put it back on the wall")
                    .on_click(move || {
                        let r = restore.clone();
                        let a = a1.clone();
                        std::thread::spawn(move || r(a));
                    }),
                button("Remove…")
                    .w(label_w("Remove…", 13.0, 600) + 32.0)
                    .on_click(move || remove(a2.clone())),
            ];
        }
        let mut ends = build_talk_header(
            &f.hub,
            snap,
            {
                let send = f.ui.send_to_original.clone();
                let a = a.clone();
                move || send(a.clone())
            },
            {
                let open_chg = f.ui.open_changes_at.clone();
                move |orig, path| open_chg(orig, path)
            },
            {
                let this = this.clone();
                move |msg| this.borrow().say(msg)
            },
        );
        ends.push(f.chg_chip.clone());
        ends.push(f.finish_chip.clone());
        if let Some(t) = &f.term {
            ends.push(t.borrow().chip.clone());
        }
        if let Some(w) = &f.web {
            ends.push(w.borrow().chip.clone());
        }
        ends.push(f.effort_box.clone());
        ends.push(f.mode_box.clone());
        let interrupt = f.ui.interrupt.clone();
        let a_int = a.clone();
        ends.push(icon_button(IC_PAUSE, &format!("Interrupt the turn ({MOD_LABEL}.)"), move || {
            interrupt(a_int.clone())
        }));
        if !Arc::ptr_eq(&a, &f.hub.dispatcher) {
            let arch = f.ui.archive_session.clone();
            let end = f.ui.confirm_end.clone();
            let a1 = a.clone();
            let a2 = a;
            ends.push(icon_button(IC_ARCHIVE, "Archive…", move || arch(a1.clone())));
            ends.push(icon_button(IC_POWER, "End session…", move || end(a2.clone())));
        }
        ends
    }

    /// Go `(*focusView).showAgent`.
    pub fn show_agent(&mut self, s: &Snapshot) {
        let mut line = provider_name(&s.meta.provider).to_string();
        if !s.meta.model.is_empty() {
            line.push_str(" · ");
            line.push_str(&s.meta.model);
        }
        let effort = shown_effort(&s.reported_effort, &s.meta.effort);
        if !effort.is_empty() {
            line.push_str(" · ");
            line.push_str(effort);
            line.push_str(" effort");
        }
        let set = (self.ui.get_settings)();
        let (glyph, ink) = session_glyph(&set, &s.meta, "$inkFaint");
        let key = format!("{line}|{glyph}|{ink}");
        if key == self.agent_key {
            return;
        }
        self.agent_key = key;
        let c = ink_chip(&line, &glyph, &ink);
        self.agent_chip.clear();
        self.agent_chip.w(text_w(&line, 11.0, false) + 30.0).add(c);

        self.effort_box.clear();
        let Some(opts) = efforts(&s.meta.provider, &s.meta.model) else {
            self.effort_box.w(0.0);
            return;
        };
        let (names, cur) = effort_choices(&opts, effort);
        let items: Vec<ContextItem> = names
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let n2 = n.clone();
                let opts2 = opts.clone();
                let set_eff = self.ui.set_effort.clone();
                let a = self.agent.clone();
                ContextItem::new(n, move || {
                    if opts2.iter().any(|x| x == &n2) {
                        let se = set_eff.clone();
                        let a = a.clone();
                        let n = n2.clone();
                        std::thread::spawn(move || se(a, n));
                    }
                })
                .checked(i == cur)
            })
            .collect();
        let chip = menu_chip(IC_BRAIN, &names[cur], "Reasoning effort", items);
        self.effort_box.w(prop_w(&chip)).add(chip);
    }

    /// Go `(*focusView).showMode`.
    pub fn show_mode(&mut self, mode: &str) {
        let allowed_str = self
            .allowed_modes
            .as_ref()
            .map(|v| v.join(","))
            .unwrap_or_default();
        let key = format!("{mode}|{allowed_str}");
        if key == self.mode_key {
            return;
        }
        self.mode_key = key;
        if self.agent.snapshot().meta.about.is_some() {
            self.mode_box.clear().w(0.0);
            return;
        }
        let cur = MODES.iter().position(|&m| m == mode).unwrap_or(0);
        let items: Vec<ContextItem> = MODES
            .iter()
            .enumerate()
            .map(|(i, &m)| {
                let disabled = self
                    .allowed_modes
                    .as_ref()
                    .is_some_and(|allowed| !allowed.iter().any(|x| x == m));
                let pick = self.ui.pick_mode.clone();
                let a = self.agent.clone();
                let m_str = m.to_string();
                ContextItem::new(MODE_LABELS[i], move || pick(a.clone(), m_str.clone()))
                    .checked(i == cur)
                    .disabled(disabled)
            })
            .collect();
        let c = menu_chip(IC_HAND, MODE_LABELS[cur], "Permission mode", items);
        self.mode_box.clear();
        self.mode_box.w(prop_w(&c)).add(c);
    }

    fn load_allowed_modes(this: &Rc<RefCell<Self>>) {
        let (session, meta, loader) = {
            let f = this.borrow();
            (f.ui.session.clone(), f.agent.snapshot().meta, f.ui.load_allowed_modes.clone())
        };
        let Some(s) = session else { return };
        let pinned = s.pin(this.clone());
        std::thread::spawn(move || {
            let allowed = loader(&meta);
            pinned.update(move |fv| {
                let mut f = fv.borrow_mut();
                f.allowed_modes = allowed;
                let mode = f.agent.snapshot().meta.mode;
                f.show_mode(&mode);
                f.fit_head();
            });
        });
    }

    /// Go `(*focusView).fitHead` (focus_head.go).
    pub fn fit_head(&mut self) {
        let (Some(row), Some(ends), Some(head), Some(top), Some(back), Some(title_row)) = (
            self.row.clone(),
            self.ends.clone(),
            self.head.clone(),
            self.top.clone(),
            self.back.clone(),
            self.title_row.clone(),
        ) else {
            return;
        };
        let clear = HEAD_EDGE + stack_w(&ends) + HEAD_CLEAR;
        head.anchor(A::new().left(HEAD_LEFT).right(clear).center_y(0.0));
        let avail = if self.top_w > 0.0 { self.top_w - HEAD_LEFT - clear } else { f64::INFINITY };
        let back_w = back.children().first().map(prop_w).unwrap_or(28.0);
        set_kid(&top, &back, self.top_w <= 0.0 || self.top_w - clear >= HEAD_EDGE + back_w + HEAD_END_GAP);
        let title_w_full = label_w(&self.title_text, 15.0, 650);
        let status_w = if self.state_text.is_empty() { 0.0 } else { label_w(&self.state_text, 12.0, 550) + 4.0 };
        let (chip, stat, tw) = fit_head_row(
            avail,
            prop_w(&self.icon.box_),
            title_w_full,
            stack_gap(&title_row) + stack_w(&self.op.box_),
            prop_w(&self.agent_chip),
            status_w,
            self.flags.w,
        );
        self.title.w(tw);
        self.state_box.w(status_w);
        let mut kids = vec![self.icon.box_.clone(), title_row];
        if chip {
            kids.push(self.agent_chip.clone());
        }
        if stat && status_w > 0.0 {
            kids.push(self.state_box.clone());
        }
        if self.flags.w > 0.0 {
            kids.push(self.flags.box_.clone());
        }
        set_kids(&row, &kids);
    }

    /// Go `(*focusView).measureHead` (focus_head.go).
    pub fn measure_head(this: &Rc<RefCell<Self>>) {
        let Some(top) = this.borrow().top.clone() else { return };
        let this2 = this.clone();
        top.bounds(move |_, _, w, _| {
            let ui = {
                let mut f = this2.borrow_mut();
                if (w - f.top_w).abs() < 1e-6 && w > 0.0 {
                    return;
                }
                f.top_w = w;
                f.fit_head();
                f.ui.clone()
            };
            let this3 = this2.clone();
            UiHost::later(&ui, Duration::from_millis(100), move || FocusView::measure_head(&this3));
        });
    }

    /// Go `(*focusView).keepDraft`.
    pub fn keep_draft(&self) {
        if self.archived || self.editing != 0 {
            return;
        }
        self.hub.set_draft(
            &self.agent,
            Draft { text: value_of(&self.composer), images: self.tray.borrow().imgs.clone() },
        );
    }

    /// Go `(*focusView).restoreDraft`.
    pub fn restore_draft(&self) {
        self.composer.set_value_now(&self.hub.draft(&self.agent).text);
    }

    /// Go `(*focusView).say`.
    pub fn say(&self, text: &str) {
        self.note.set_text(text);
        self.note_bar.h(if text.is_empty() { 0.0 } else { 28.0 });
    }

    /// Go `(*focusView).submit`.
    pub fn submit(this: &Rc<RefCell<Self>>, s: &str) {
        let mention = this.borrow().mention.clone();
        if !mention.borrow().exact(s) && Mentions::tab(&mention, false, s, -1) {
            return;
        }
        FocusView::send(this, s);
    }

    /// Go `(*focusView).send`.
    pub fn send(this: &Rc<RefCell<Self>>, text: &str) {
        if this.borrow().editing != 0 {
            FocusView::save_edit(this, text);
            return;
        }
        let (has_imgs, mention, session, composer, tray, hub, agent, send_fn) = {
            let f = this.borrow();
            let has_imgs = !f.tray.borrow().imgs.is_empty();
            (
                has_imgs,
                f.mention.clone(),
                f.ui.session.clone(),
                f.composer.clone(),
                f.tray.clone(),
                f.hub.clone(),
                f.agent.clone(),
                f.ui.send_images.clone(),
            )
        };
        if text.trim().is_empty() && !has_imgs {
            return;
        }
        composer.clear_value();
        Mentions::input(&mention, session.as_ref(), "");
        this.borrow().keep_draft();
        if text.split_whitespace().next() == Some("/clear") && !Arc::ptr_eq(&agent, &hub.dispatcher) {
            this.borrow().say("/clear is only available in the dispatcher.");
            return;
        }
        this.borrow().say("");
        let imgs = Tray::take(&tray);
        let text = text.to_string();
        std::thread::spawn(move || send_fn(agent, text, imgs));
    }

    /// Go `(*focusView).edit`.
    pub fn edit(this: &Rc<RefCell<Self>>, id: i64) {
        let (editing, agent, ui) = {
            let f = this.borrow();
            (f.editing, f.agent.clone(), f.ui.clone())
        };
        let text = if editing != 0 && editing != id {
            match (ui.switch_edit)(&agent, editing, id) {
                Some(t) => t,
                None => {
                    let mut f = this.borrow_mut();
                    f.editing = 0;
                    f.restore_draft();
                    return;
                }
            }
        } else {
            this.borrow().keep_draft();
            match (ui.begin_edit)(&agent, id) {
                Some(t) => t,
                None => return,
            }
        };
        let mut f = this.borrow_mut();
        f.editing = id;
        f.composer.set_value_now(&text);
        f.composer.focus();
        f.say("Editing a pending message. Enter saves it, Esc cancels.");
    }

    /// Go `(*focusView).editNewest`.
    pub fn edit_newest(this: &Rc<RefCell<Self>>) {
        let newest = this.borrow().agent.snapshot().queued.last().map(|q| q.id);
        if let Some(id) = newest {
            FocusView::edit(this, id);
        }
    }

    /// Go `(*focusView).saveEdit`.
    pub fn save_edit(this: &Rc<RefCell<Self>>, text: &str) {
        let (id, agent, end_edit) = {
            let mut f = this.borrow_mut();
            let id = f.editing;
            f.editing = 0;
            f.restore_draft();
            f.say("");
            (id, f.agent.clone(), f.ui.end_edit.clone())
        };
        let text = text.to_string();
        std::thread::spawn(move || end_edit(agent, id, text, true));
    }

    /// Go `(*focusView).cancelEdit`.
    pub fn cancel_edit(this: &Rc<RefCell<Self>>) {
        let (id, agent, end_edit) = {
            let mut f = this.borrow_mut();
            if f.editing == 0 {
                return;
            }
            let id = f.editing;
            f.editing = 0;
            f.restore_draft();
            f.say("");
            (id, f.agent.clone(), f.ui.end_edit.clone())
        };
        std::thread::spawn(move || end_edit(agent, id, String::new(), false));
    }

    /// Go `(*focusView).sendNow`.
    pub fn send_now(this: &Rc<RefCell<Self>>) {
        let text = value_of(&this.borrow().composer);
        if this.borrow().editing != 0 {
            let (id, agent, end_edit, send_now_fn) = {
                let mut f = this.borrow_mut();
                let id = f.editing;
                f.editing = 0;
                f.restore_draft();
                f.say("");
                (id, f.agent.clone(), f.ui.end_edit.clone(), f.ui.send_now_images.clone())
            };
            std::thread::spawn(move || {
                end_edit(agent.clone(), id, text, true);
                send_now_fn(agent, String::new(), Vec::new());
            });
            return;
        }
        let (composer, mention, session, tray, agent, send_now_fn) = {
            let f = this.borrow();
            (
                f.composer.clone(),
                f.mention.clone(),
                f.ui.session.clone(),
                f.tray.clone(),
                f.agent.clone(),
                f.ui.send_now_images.clone(),
            )
        };
        composer.clear_value();
        Mentions::input(&mention, session.as_ref(), "");
        this.borrow().say("");
        let imgs = Tray::take(&tray);
        this.borrow().keep_draft();
        std::thread::spawn(move || send_now_fn(agent, text, imgs));
    }

    /// Go `(*focusView).dropSubs`.
    pub fn drop_subs(this: &Rc<RefCell<Self>>) {
        loop {
            let sv = this.borrow().subv.clone();
            let Some(sv) = sv else { break };
            SubView::drop_now(&sv);
        }
    }

    /// Go `(*focusView).paneW`.
    pub fn pane_w(&self) -> f64 {
        let w = self.ui.session.as_ref().map(|s| s.viewport().0).unwrap_or(1320.0);
        let sw = (self.ui.get_settings)().sidebar_w as f64;
        w - sidebar_width(sw)
    }

    /// Go `(*focusView).inlineW`.
    pub fn inline_w(&self) -> f64 {
        self.pane_w() - 2.0 * 28.0 - 76.0
    }

    /// Go `(*focusView).update`.
    pub fn update(this: &Rc<RefCell<Self>>, s: &Snapshot) {
        let need_card = {
            let mut f = this.borrow_mut();
            let set = (f.ui.get_settings)();
            let tok = format!("${}", state_token(s.state));
            f.title.set_text(&s.meta.title);
            f.title_text = s.meta.title.clone();
            let st_text = if s.state == State::Background {
                waiting_on(&s.subs)
            } else {
                s.state.to_string()
            };
            f.state_l.set_text(&st_text).set_color(&tok);
            f.state_text = st_text;
            f.subs_ok = subs_viewable_meta(&s.meta);
            f.icon.set(&set, state_icon(s.state), &tok);

            let mut where_str = short_path_on(&s.meta.host, &s.meta.cwd);
            if !s.meta.host.is_empty() {
                where_str = format!("{}: {where_str}", s.meta.host);
            }
            if !s.branch.is_empty() {
                where_str.push_str("  ·  ");
                where_str.push_str(&s.branch);
            }
            if !s.meta.goal.is_empty() {
                where_str = format!("{}  ·  {where_str}", s.meta.goal);
            }
            f.sub.set_text(&where_str);
            if !Arc::ptr_eq(&f.agent, &f.hub.dispatcher) {
                let open_op = f.ui.open_operator.clone();
                let sess = f.ui.session.clone();
                op_slot_show_with(&mut f.op, &set, sess.as_ref(), &s.meta.operator, move |id| {
                    open_op(id)
                });
            }
            let script_badges: Vec<TileFlag> = f
                .hub
                .scripts()
                .as_any()
                .downcast_ref::<sb_scripts::ScriptHost>()
                .map(|host| {
                    host.badges_for(&f.agent)
                        .into_iter()
                        .map(|fl| TileFlag {
                            glyph: fl.glyph,
                            color: fl.color,
                            tip: fl.tip,
                            text: fl.text,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let session_flags: Vec<TileFlag> =
                crate::changes_view::overlap::session_flags(&f.hub, &f.agent, s, false, &script_badges)
                    .into_iter()
                    .map(|fl| TileFlag {
                        glyph: fl.glyph,
                        color: fl.color,
                        tip: fl.tip,
                        text: fl.text,
                    })
                    .collect();
            flag_row_set(&mut f.flags, &session_flags);
            f.show_agent(s);
            f.show_mode(&s.meta.mode);
            f.fit_head();
            f.turn_from = s.turn_from;
            f.cost = shown_cost(s);
            f.ctx_used = s.ctx_used;
            f.ctx_window = s.ctx_window;

            let act = if f.archived {
                format!("Archived {}. Restore puts it back on the wall.", ago_label(s.meta.archived, clock::now()))
            } else if s.state == State::Failed {
                one_line(&s.err)
            } else if s.activity.is_empty() && s.state == State::Done {
                sb_core::state_word("done").into()
            } else if s.state == State::Background {
                format!("{}. Each one wakes it when it finishes; a message reaches it now.", waiting_on(&s.subs))
            } else if s.state == State::Interrupted && s.meta.last == "background" {
                "Its background work stopped when Switchboard quit. Sending a message picks it up again.".into()
            } else if s.state == State::Interrupted {
                "Switchboard quit in the middle of its turn. Sending a message picks it up again.".into()
            } else if s.state == State::Waiting {
                format!(
                    "{}, resumes {}. Sending a message resumes it now.",
                    sb_core::state_word("wait"),
                    resume_label(s.meta.resume_at, clock::now())
                )
            } else if s.activity.is_empty() && s.state == State::Ended {
                "The session ended. Sending a message picks the conversation up again.".into()
            } else if s.state == State::NeedsYou {
                "Waiting for you".into()
            } else {
                s.activity.clone()
            };
            f.activity.set_text(&act);
            f.activity_fx.set(&set, &act, 12.0, true, thinking(s));
            let colored = matches!(
                s.state,
                State::NeedsYou | State::Failed | State::Interrupted | State::Waiting | State::Background
            );
            f.activity.set_color(if colored { tok.as_str() } else { "$inkDim" });

            let key = s.pending.first().map(|p| p.req_id.clone()).unwrap_or_default();
            let changed = f.state != Some(s.state) || key != f.pend_key;
            if changed {
                f.state = Some(s.state);
                f.pend_key = key;
                f.restyle(&set);
                f.status_bar.h(if s.state == State::NeedsYou { 0.0 } else { 30.0 });
            }
            changed
        };

        FocusView::show_state_hit(this, s);
        FocusView::show_work(this, &s.subs);
        FocusView::sync_feed(this, s);
        FocusView::mark_restores(this, &s.meta.checkpoints);
        FocusView::show_queued(this, &s.queued, s.state);
        if need_card {
            FocusView::build_card(this, s);
        }
        FocusView::show_memory(this, s);
        this.borrow().keep_seen(&s.entries);
        this.borrow().tick_clock();
    }

    /// Port of Go `(f *focusView) discuss(file, lines)` (talk_view.go).
    pub fn discuss(this: &Rc<RefCell<Self>>, file: String, lines: Vec<DiffLine>) {
        let (hub, agent, ui, provider) = {
            let f = this.borrow();
            (
                f.hub.clone(),
                f.agent.clone(),
                f.ui.clone(),
                f.agent.snapshot().meta.provider,
            )
        };
        let close = ui.close_dialog.clone();
        let close2 = ui.close_dialog.clone();
        let open_agent = ui.open_agent.clone();
        let dlg = build_discuss_dialog(
            &provider,
            file,
            lines,
            ui.session.as_ref(),
            move || close(),
            move |role, text, file, lines| {
                hub.start_talk(&agent, &role, &text, &file, &lines)
                    .map_err(|e| e.to_string())
            },
            move |talk| {
                close2();
                open_agent(talk);
            },
        );
        (ui.show_dialog)(dlg);
    }

    /// Port of Go `(f *focusView) talkActions(file, all, lo, hi)` (talk_view.go).
    pub fn talk_actions(
        this: &Rc<RefCell<Self>>,
        file: &str,
        all: &[DiffLine],
        lo: usize,
        hi: usize,
    ) -> Vec<RowAction> {
        let (hub, agent, open_agent) = {
            let f = this.borrow();
            (f.hub.clone(), f.agent.clone(), f.ui.open_agent.clone())
        };
        let slice = all.get(lo..=hi).unwrap_or(&[]).to_vec();
        let file_s = file.to_string();
        let this_d = this.clone();
        let mut acts = vec![RowAction {
            label: "Discuss".into(),
            run: Rc::new(move || FocusView::discuss(&this_d, file_s.clone(), slice.clone())),
        }];
        let talks = hub.talks_on(&agent, file, all, lo, hi);
        if let Some(t) = talks.last() {
            let role = t
                .snapshot()
                .meta
                .about
                .as_ref()
                .map(|ab| ab.role.clone())
                .unwrap_or_else(|| "Discussion".into());
            let t_c = t.clone();
            acts.push(RowAction {
                label: format!("Open {role}"),
                run: Rc::new(move || open_agent(t_c.clone())),
            });
        }
        acts
    }

    /// Port of Go `(f *focusView) loadFinish()` (finish.go).
    pub fn load_finish(this: &Rc<RefCell<Self>>) {
        let (session, hub, agent, archived) = {
            let f = this.borrow();
            (f.ui.session.clone(), f.hub.clone(), f.agent.clone(), f.archived)
        };
        let Some(sess) = session else { return };
        if archived || Arc::ptr_eq(&agent, &hub.dispatcher) {
            return;
        }
        let m = agent.snapshot().meta;
        let pinned = sess.pin(Rc::downgrade(this));
        std::thread::spawn(move || {
            let cli = finish_cli(&hub, &m);
            pinned.update(move |w| {
                if let Some(fv) = w.upgrade() {
                    FocusView::show_finish(&fv, cli);
                }
            });
        });
    }

    /// Port of Go `(f *focusView) showFinish(cli)` (finish.go).
    pub fn show_finish(this: &Rc<RefCell<Self>>, cli: String) {
        let mut f = this.borrow_mut();
        if cli == f.finish_cli {
            return;
        }
        f.finish_cli = cli.clone();
        let m = f.agent.snapshot().meta;
        let open_pr = f.ui.open_pr_dialog.clone();
        let a = f.agent.clone();
        let cli_c = cli.clone();
        show_finish_chip(&f.finish_chip, &cli, &m, move || open_pr(a.clone(), cli_c.clone()));
        f.fit_head();
    }

    /// Port of Go `(f *focusView) arrive()` (seen.go).
    pub fn arrive(this: &Rc<RefCell<Self>>) {
        let (focused, entries) = {
            let mut f = this.borrow_mut();
            let focused = f.ui.session.as_ref().is_some_and(Session::focused);
            f.viewing = focused;
            (focused, f.agent.snapshot().entries)
        };
        if focused {
            this.borrow().keep_seen(&entries);
        }
    }

    /// Port of Go `(f *focusView) depart()` (seen.go).
    pub fn depart(this: &Rc<RefCell<Self>>) {
        let (was_viewing, entries, hub) = {
            let mut f = this.borrow_mut();
            let w = f.viewing;
            f.viewing = false;
            (w, f.agent.snapshot().entries, f.hub.clone())
        };
        if was_viewing {
            let agent = this.borrow().agent.clone();
            let mut inner = agent.mu.lock();
            if let Some(at) = entries.iter().map(|e| e.at).filter(|t| !t.is_zero()).max() {
                if at > inner.meta.seen {
                    inner.meta.seen = at;
                }
            }
        }
        std::thread::spawn(move || hub.save());
    }

    fn keep_seen(&self, entries: &[Entry]) {
        if !self.viewing {
            return;
        }
        let Some(at) = entries.iter().map(|e| e.at).filter(|t| !t.is_zero()).max() else {
            return;
        };
        let updated = {
            let mut inner = self.agent.mu.lock();
            if at > inner.meta.seen {
                inner.meta.seen = at;
                true
            } else {
                false
            }
        };
        if updated {
            self.agent.changed();
        }
    }

    /// Port of Go `(f *focusView) showMemory()` (operator_wall.go).
    pub fn show_memory(this: &Rc<RefCell<Self>>, s: &Snapshot) {
        let (op_id, session_id, view_weak) = {
            let f = this.borrow();
            (s.meta.operator.clone(), s.meta.id.clone(), f.ui.view.clone())
        };
        let key = format!("{op_id}|{session_id}|{}", s.entries.len());
        if this.borrow().mem_key == key {
            return;
        }
        this.borrow_mut().mem_key = key;
        if op_id.is_empty() {
            this.borrow().mem.clear().h(0.0);
            return;
        }
        let set = (this.borrow().ui.get_settings)();
        let Some(op) = set.operators.iter().find(|o| o.id == op_id).cloned() else {
            this.borrow().mem.clear().h(0.0);
            return;
        };
        let list: Vec<sb_opmem::Entry> = operator_store(&op_id)
            .entries()
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.session == session_id)
            .collect();
        this.borrow_mut().mem_list = list.clone();
        let mem = this.borrow().mem.clone();
        let open = this.borrow().mem_open;
        let this_t = Rc::downgrade(this);
        let op_t = op.clone();
        let vw = view_weak.clone();
        if let Some(vr) = view_weak.upgrade() {
            if let Ok(v) = vr.try_borrow() {
                build_operator_memory(&v, &mem, &op, &list, open, move || {
                    if let (Some(fv), Some(vr)) = (this_t.upgrade(), vw.upgrade()) {
                        let (next_open, list_c, mem_c) = {
                            let mut f = fv.borrow_mut();
                            f.mem_open = !f.mem_open;
                            (f.mem_open, f.mem_list.clone(), f.mem.clone())
                        };
                        if let Ok(v) = vr.try_borrow() {
                            let fv2 = Rc::downgrade(&fv);
                            let vw2 = Rc::downgrade(&vr);
                            let op2 = op_t.clone();
                            build_operator_memory(&v, &mem_c, &op_t, &list_c, next_open, move || {
                                if let Some(fv3) = fv2.upgrade() {
                                    fv3.borrow_mut().mem_key.clear();
                                    let snap = fv3.borrow().agent.snapshot();
                                    FocusView::show_memory(&fv3, &snap);
                                }
                                let _ = (&vw2, &op2);
                            });
                        }
                    }
                });
            }
        }
    }

    fn show_state_hit(this: &Rc<RefCell<Self>>, s: &Snapshot) {
        let mut f = this.borrow_mut();
        let hit = s.state == State::Background && !s.subs.is_empty() && f.subs_ok;
        if hit == f.state_hit {
            return;
        }
        f.state_hit = hit;
        f.state_box.clear();
        f.state_box.add(f.state_l.clone());
        if hit {
            let this2 = this.clone();
            let first = s.subs[0].clone();
            f.state_box.add(
                glass()
                    .hover_fill("$hover")
                    .anchor(A::fill())
                    .tip("Show what it is doing")
                    .on_pick(move |_, _, _| {
                        SubView::open(&this2, first.clone());
                    }),
            );
        }
    }

    fn show_work(this: &Rc<RefCell<Self>>, subs: &[Sub]) {
        let key = format!(
            "{:?}",
            subs.iter()
                .map(|s| (&s.id, &s.kind, &s.desc, s.bg, &s.agent, &s.out))
                .collect::<Vec<_>>()
        );
        {
            let f = this.borrow();
            if key == f.work_key {
                for (i, s) in subs.iter().enumerate() {
                    if let Some(st) = f.work_steps.get(i) {
                        let txt = if s.activity.is_empty() { String::new() } else { plain_activity(&s.activity) };
                        st.set_text(txt);
                    }
                }
                return;
            }
        }
        let mut f = this.borrow_mut();
        f.work_key = key;
        f.work.clear();
        f.work_timers.clear();
        f.work_steps.clear();
        if subs.is_empty() {
            f.work.h(0.0);
            return;
        }
        let rows = vstack().gap(4.0).align(Align::Stretch).anchor(A::new().left(24.0).right(24.0).top(8.0));
        for s in subs {
            let (color, kind) = if s.bg {
                let k = match s.kind.as_str() {
                    "agent" => "Agent",
                    "command" => "Command",
                    "monitor" => "Monitor",
                    _ => "",
                };
                ("$stBg", k)
            } else {
                ("$stWork", "Helper")
            };
            let step_txt = if s.activity.is_empty() { String::new() } else { plain_activity(&s.activity) };
            let step = label(step_txt)
                .font_size(12.0)
                .mono()
                .color("$inkDim")
                .anchor(A::new().left(0.0).right(0.0).center_y(0.0));
            f.work_steps.push(step.clone());
            let d = clock::now().0.signed_duration_since(s.start.0).to_std().unwrap_or(Duration::ZERO);
            let timer = label(elapsed(d)).font_size(12.0).color("$inkFaint");
            f.work_timers.push(WorkTimer { start: s.start, label: timer.clone() });
            let line = hstack().gap(10.0).align(Align::Center).h(20.0).anchor(A::fill()).kids([
                label(kind).font_size(11.0).weight(650).color(color).w(64.0),
                label(clip(&s.desc, 60)).font_size(12.0).color("$ink"),
                panel().fill(1.0).h(20.0).clips().kids([step]),
                timer,
            ]);
            let row = panel().h(20.0).kids([line]);
            if f.subs_ok {
                let this2 = this.clone();
                let s2 = s.clone();
                row.add(
                    glass()
                        .hover_fill("$hover")
                        .anchor(A::fill())
                        .tip("Open it")
                        .on_pick(move |_, _, _| {
                            SubView::open(&this2, s2.clone());
                        }),
                );
            }
            rows.add(row);
        }
        f.work.kids([
            panel().h(1.0).bg("$edgeSoft").anchor(A::new().left(0.0).right(0.0).top(0.0)),
            rows,
        ]);
        f.work.h(16.0 + 24.0 * subs.len() as f64);
    }

    /// Go `(*focusView).syncFeed`.
    pub fn sync_feed(this: &Rc<RefCell<Self>>, s: &Snapshot) {
        let need_start = {
            let mut f = this.borrow_mut();
            if !f.opened || s.cleared != f.cleared {
                f.opened = true;
                f.cleared = s.cleared;
                true
            } else {
                false
            }
        };
        if need_start {
            FocusView::start_feed(this, &s.entries);
        }
        for (i, e) in s.entries.iter().enumerate() {
            let shown_len = this.borrow().shown.len();
            if i >= shown_len {
                let sh = FocusView::add_entry(this, &s.entries, i);
                this.borrow_mut().shown.push(sh);
                continue;
            }
            let need_refresh = {
                let f = this.borrow();
                f.shown[i].built() && f.shown[i].rev != e.rev
            };
            if need_refresh {
                FocusView::refresh_entry(this, i, e);
            }
        }
    }

    fn start_feed(this: &Rc<RefCell<Self>>, es: &[Entry]) {
        {
            let mut f = this.borrow_mut();
            f.feed.clear();
            f.more = vstack().align(Align::Stretch);
            f.list = vstack().gap(16.0).align(Align::Stretch);
            let (from, windows) = feed_windows(es.len(), |k| es[k].kind == EntryKind::Tool);
            f.from = from;
            f.shown = (0..from).map(|_| Shown::default()).collect();
            f.run = None;
            f.asks.clear();
            f.earlier = windows
                .into_iter()
                .map(|(lo, hi)| Chunk { node: vstack().gap(16.0).align(Align::Stretch), lo, hi })
                .collect();
            f.feed.add(f.more.clone());
            for c in f.earlier.iter().rev() {
                f.feed.add(c.node.clone());
            }
            f.feed.add(f.list.clone());
        }
        FocusView::draw_more(this);
    }

    fn draw_more(this: &Rc<RefCell<Self>>) {
        let f = this.borrow();
        f.more.clear();
        if f.from == 0 || f.earlier.is_empty() {
            return;
        }
        let (lbl, tip) = more_label(f.from, f.earlier[0].lo);
        let this2 = this.clone();
        f.more.kids([
            hstack().kids([button(lbl).tip(tip).on_click(move || FocusView::show_earlier(&this2))]),
            panel().h(16.0),
        ]);
    }

    /// Go `(*focusView).showEarlier`.
    pub fn show_earlier(this: &Rc<RefCell<Self>>) {
        let (c, snap) = {
            let mut f = this.borrow_mut();
            if f.earlier.is_empty() {
                return;
            }
            let c = f.earlier.remove(0);
            let snap = f.agent.snapshot();
            if snap.cleared != f.cleared || c.hi > snap.entries.len() {
                return;
            }
            (c, snap)
        };
        let (recent_list, recent_run) = {
            let mut f = this.borrow_mut();
            let rl = std::mem::replace(&mut f.list, c.node.clone());
            let rr = f.run.take();
            (rl, rr)
        };
        for i in c.lo..c.hi {
            let sh = FocusView::add_entry(this, &snap.entries, i);
            this.borrow_mut().shown[i] = sh;
        }
        {
            let mut f = this.borrow_mut();
            if let Some(run) = f.run.take() {
                Self::fold_run(&run);
            }
            f.list = recent_list;
            f.run = recent_run;
            let end = panel().h(16.0);
            c.node.add(end.clone());
            end.reveal();
            f.from = c.lo;
        }
        FocusView::draw_more(this);
        FocusView::mark_restores(this, &snap.meta.checkpoints);
    }

    fn mark_restores(this: &Rc<RefCell<Self>>, cps: &[String]) {
        let mut f = this.borrow_mut();
        for u in &mut f.asks {
            if u.done || u.n >= cps.len() {
                continue;
            }
            u.done = true;
            if cps[u.n].is_empty() {
                continue;
            }
            let n = u.n;
            let text = u.text.clone();
            let this2 = this.clone();
            u.row.add(panel().w(28.0).h(20.0).kids([
                icon(IC_RETRY, 13.0, "$inkFaint").anchor(A::new().center_x(0.0).center_y(0.0)),
                glass()
                    .hover_fill("$hover")
                    .anchor(A::fill())
                    .tip("Restore files to before this message")
                    .on_pick(move |_, _, _| FocusView::confirm_restore(&this2, n, &text)),
            ]));
        }
    }

    fn confirm_restore(this: &Rc<RefCell<Self>>, n: usize, text: &str) {
        let (meta, agent, ui) = {
            let f = this.borrow();
            (f.agent.snapshot().meta, f.agent.clone(), f.ui.clone())
        };
        let err_l = label("").font_size(12.0).color("$stFail");
        let close1 = ui.close_dialog.clone();
        let close2 = ui.close_dialog.clone();
        let restore_fn = ui.restore_checkpoint.clone();
        let pinned = ui.session.as_ref().map(|s| s.pin((err_l.clone(), close2.clone())));
        let text_owned = text.to_string();

        let dlg = dialog("Restore files?").card_size(480.0, 200.0).kids([
            label(format!(
                "Puts every file in {} back to how it was just before “{}”. Changes made after that, by the agent or by you, are lost. The conversation stays, and the agent is told on your next message.",
                short_path_on(&meta.host, &meta.cwd),
                clip(&one_line(text), 60)
            ))
            .font_size(13.0)
            .color("$inkDim")
            .wrap()
            .anchor(A::new().left(20.0).right(20.0).top(16.0)),
            err_l.clone().anchor(A::new().left(20.0).right(200.0).bottom(26.0)),
            hstack()
                .gap(8.0)
                .anchor(A::new().right(20.0).bottom(20.0))
                .kids([
                    button("Cancel").on_click(move || close1()),
                    button("Restore files").primary().on_click(move || {
                        err_l.set_text("Restoring…");
                        if let Some(p) = pinned.clone() {
                            let rfn = restore_fn.clone();
                            let a = agent.clone();
                            let t = text_owned.clone();
                            std::thread::spawn(move || {
                                let res = rfn(a, n, t);
                                p.update(move |(err_l, close)| match res {
                                    Ok(()) => close(),
                                    Err(e) => {
                                        err_l.set_text(&e);
                                    }
                                });
                            });
                        } else {
                            match restore_fn(agent.clone(), n, text_owned.clone()) {
                                Ok(()) => close2(),
                                Err(e) => {
                                    err_l.set_text(&e);
                                }
                            }
                        }
                    }),
                ]),
        ]);
        (ui.show_dialog)(dlg);
    }

    fn add_entry(this: &Rc<RefCell<Self>>, es: &[Entry], i: usize) -> Shown {
        let e = &es[i];
        if e.kind == EntryKind::Tool {
            return FocusView::add_tool(this, e, i);
        }
        {
            let mut f = this.borrow_mut();
            if let Some(run) = f.run.take() {
                Self::fold_run(&run);
            }
        }
        if e.kind == EntryKind::Widget {
            return FocusView::add_widget(this, e, i);
        }
        let gutter = label("").font_size(12.0).weight(600).w(72.0);
        let body = vstack().gap(4.0).fill(1.0).align(Align::Stretch);

        match e.kind {
            EntryKind::User => {
                let mut text = e.text.clone();
                if e.from == "switchboard" {
                    gutter.set_text("Switchboard").set_color("$inkFaint").weight(400);
                    text = text.strip_prefix("[switchboard]").unwrap_or(&text).trim().to_string();
                } else if e.from == "dispatcher" {
                    gutter.set_text("Dispatcher").set_color("$accent");
                } else if e.from == "parent" {
                    gutter.set_text("Parent").set_color("$inkDim");
                } else if let Some(scr) = e.from.strip_prefix("script:") {
                    gutter.set_text("Script").set_color("$inkDim").tip(format!("Sent by your script {scr}"));
                } else if let Some(ses) = e.from.strip_prefix(SESSION_ORIGIN) {
                    gutter.set_text("Session").set_color("$inkDim").tip(format!("Sent by session {ses}"));
                } else {
                    gutter.set_text("You").set_color("$accent");
                }
                if !e.images.is_empty() {
                    body.add(thumbs(&e.images));
                }
                if !text.is_empty() && e.from == "switchboard" {
                    body.add(rich_text([Span::new(&text)]).font_size(12.0).color("$inkDim").selectable());
                } else if !text.is_empty() {
                    body.add(rich_text([Span::new(&text)]).font_size(14.0).selectable());
                }
                let row = hstack().gap(12.0).kids([gutter.clone(), body.clone()]);
                let mut f = this.borrow_mut();
                f.list.add(row.clone());
                f.asks.push(UserRow { row, text: e.text.clone(), n: user_index(es, i), done: false });
                Shown { rev: e.rev, gutter: Some(gutter), body: Some(body), ..Default::default() }
            }
            EntryKind::Note => {
                gutter.set_text("");
                body.add(label(&e.text).font_size(12.0).italic().color("$inkFaint"));
                this.borrow().list.add(hstack().gap(12.0).kids([gutter.clone(), body.clone()]));
                Shown { rev: e.rev, gutter: Some(gutter), body: Some(body), ..Default::default() }
            }
            EntryKind::Assistant => {
                let (name, meta, render_md, open_link) = {
                    let f = this.borrow();
                    (f.name_str(), f.agent.snapshot().meta, f.ui.render_markdown.clone(), f.ui.open_link.clone())
                };
                gutter.set_text(name).set_color("$ink");
                let spans = render_md(&meta, &e.text);
                let txt = link_text(spans, move |act| open_link(act)).font_size(14.0).selectable();
                body.add(txt);
                this.borrow().list.add(hstack().gap(12.0).kids([gutter.clone(), body.clone()]));
                Shown { rev: e.rev, gutter: Some(gutter), body: Some(body), ..Default::default() }
            }
            EntryKind::Error => {
                gutter.set_text("Error").set_color("$stFail");
                let txt = rich_text([Span::new(&e.text).mono()]).font_size(13.0).color("$stFail").selectable();
                body.add(txt);
                this.borrow().list.add(hstack().gap(12.0).kids([gutter.clone(), body.clone()]));
                Shown { rev: e.rev, gutter: Some(gutter), body: Some(body), ..Default::default() }
            }
            EntryKind::Tool | EntryKind::Widget => unreachable!(),
        }
    }

    fn add_widget(this: &Rc<RefCell<Self>>, e: &Entry, _idx: usize) -> Shown {
        let name = this.borrow().name_str();
        let gutter = label(name).font_size(12.0).weight(600).w(72.0).color("$ink");
        let slot = vstack().fill(1.0).align(Align::Stretch);
        this.borrow().list.add(hstack().gap(12.0).kids([gutter.clone(), slot.clone()]));
        let wid = e
            .widget
            .as_ref()
            .and_then(|v| v.get("id"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut sh = Shown { rev: e.rev, gutter: Some(gutter), body: Some(slot), wid, ..Default::default() };
        FocusView::draw_widget(this, &mut sh, e);
        sh
    }

    fn refresh_widget(this: &Rc<RefCell<Self>>, idx: usize, e: &Entry) {
        let wait = {
            let f = this.borrow();
            f.shown[idx]
                .drawn
                .map(|d| WIDGET_REDRAW.saturating_sub(d.elapsed()))
                .unwrap_or(Duration::ZERO)
        };
        if wait.is_zero() {
            let mut sh = std::mem::take(&mut this.borrow_mut().shown[idx]);
            FocusView::draw_widget(this, &mut sh, e);
            this.borrow_mut().shown[idx] = sh;
            return;
        }
        let (wid, ui) = {
            let mut f = this.borrow_mut();
            if f.shown[idx].due {
                return;
            }
            f.shown[idx].due = true;
            (f.shown[idx].wid.clone(), f.ui.clone())
        };
        let this2 = this.clone();
        UiHost::later(&ui, wait, move || {
            let ok = {
                let f = this2.borrow();
                idx < f.shown.len() && f.shown[idx].wid == wid && f.shown[idx].due
            };
            if !ok {
                return;
            }
            let es = this2.borrow().agent.snapshot().entries;
            if let Some(e) = es.get(idx).filter(|e| e.kind == EntryKind::Widget) {
                let mut sh = std::mem::take(&mut this2.borrow_mut().shown[idx]);
                FocusView::draw_widget(&this2, &mut sh, e);
                this2.borrow_mut().shown[idx] = sh;
            }
        });
    }

    fn draw_widget(this: &Rc<RefCell<Self>>, sh: &mut Shown, e: &Entry) {
        sh.due = false;
        sh.drawn = Some(Instant::now());
        sh.rev = e.rev;
        let Some(val) = &e.widget else { return };
        let Ok(w) = serde_json::from_value::<Widget>(val.clone()) else { return };
        sh.wid = w.id.clone();
        let ans = e.answer.as_ref().and_then(|v| serde_json::from_value::<WidgetAnswer>(v.clone()).ok());
        let Some(slot) = &sh.body else { return };
        slot.clear();

        let (agent, is_shadow, avail, ui) = {
            let f = this.borrow();
            (f.agent.clone(), f.host.is_some(), f.inline_w(), f.ui.clone())
        };
        let wid = w.id.clone();
        let answer_fn = ui.answer_widget.clone();
        let on_open: Rc<dyn Fn(Widget)> = {
            let ui = ui.clone();
            Rc::new(move |w: Widget| {
                if let Some(im) = &w.image {
                    let close = ui.close_dialog.clone();
                    let dlg = build_open_image_dialog(
                        &w.title,
                        im,
                        ui.session.as_ref(),
                        ui.root.as_ref(),
                        move || close(),
                    );
                    (ui.show_dialog)(dlg);
                }
            })
        };
        let card = widget_card(
            &w,
            ans.as_ref(),
            move |a_val| {
                if !is_shadow {
                    let af = answer_fn.clone();
                    let ag = agent.clone();
                    let id = wid.clone();
                    std::thread::spawn(move || af(ag, id, a_val));
                }
            },
            Some(ImageRenderCtx {
                avail: ui.session.as_ref().map(|_| avail),
                session: ui.session.as_ref(),
                root: ui.root.as_ref(),
                on_open,
            }),
        );
        slot.add(card);
    }

    fn add_tool(this: &Rc<RefCell<Self>>, e: &Entry, idx: usize) -> Shown {
        let (run, set, subs_ok) = {
            let mut f = this.borrow_mut();
            let set = (f.ui.get_settings)();
            let subs_ok = f.subs_ok;
            let r = if let Some(r) = f.run.clone() {
                r
            } else {
                let body = vstack().gap(2.0).align(Align::Stretch);
                let head_l = label("")
                    .font_size(12.0)
                    .color("$inkDim")
                    .anchor(A::new().left(18.0).right(0.0).center_y(0.0));
                let r_holder: Rc<RefCell<Option<Rc<RefCell<ToolRun>>>>> = Rc::new(RefCell::new(None));
                let r_holder2 = r_holder.clone();
                let head = panel().h(24.0).kids([
                    icon(IC_CHECK, 12.0, "$stReady").anchor(A::new().left(0.0).center_y(0.0)),
                    head_l.clone(),
                    glass()
                        .hover_fill("$hover")
                        .anchor(A::fill())
                        .tip("Show every step")
                        .on_pick(move |_, _, _| {
                            if let Some(run) = r_holder2.borrow().clone() {
                                Self::unfold_run(&run);
                            }
                        }),
                ]);
                let node = vstack().gap(2.0).align(Align::Stretch).kids([body.clone()]);
                f.list.add(node.clone());
                let run = Rc::new(RefCell::new(ToolRun {
                    node,
                    head,
                    head_l,
                    body,
                    tools: Vec::new(),
                    failed: false,
                    folded: false,
                }));
                *r_holder.borrow_mut() = Some(run.clone());
                f.run = Some(run.clone());
                run
            };
            (r, set, subs_ok)
        };

        run.borrow_mut().tools.push(e.tool.clone());
        let text = if e.text.is_empty() { &e.tool } else { &e.text };
        let mark = StateMark::new(&set, None, IC_CIRCLE, 12.0, "$inkFaint");
        let name = label(tool_name(&e.tool)).font_size(12.0).color("$inkFaint");
        let timer = label("").font_size(12.0).color("$inkFaint");
        let sum = label(clip(text, 96)).font_size(12.0).mono().color("$inkDim").clips();
        let stat = rich_text([]).font_size(11.0).w(0.0);

        let hit = if (e.tool == "Agent" || e.tool == "Task") && !e.id.is_empty() && subs_ok {
            let s = Sub { id: e.id.clone(), kind: "agent".into(), desc: text.to_string(), bg: e.bg, ..Default::default() };
            let this2 = this.clone();
            glass()
                .hover_fill("$hover")
                .anchor(A::fill())
                .tip("Open this sub-agent")
                .on_pick(move |_, _, _| {
                    SubView::open(&this2, s.clone());
                })
        } else {
            let this2 = this.clone();
            glass()
                .hover_fill("$hover")
                .anchor(A::fill())
                .tip("Show the output")
                .on_pick(move |_, _, _| FocusView::toggle(&this2, idx))
        };

        let row = panel().h(22.0).kids([
            mark.box_.clone().anchor(A::new().left(-2.0).center_y(0.0)),
            name.clone().anchor(A::new().left(20.0).center_y(0.0)),
            sum.clone().anchor(A::new().left(84.0).right(60.0).center_y(0.0)),
            stat.clone().anchor(A::new().right(60.0).center_y(0.0)),
            timer.clone().anchor(A::new().right(0.0).center_y(0.0)),
            hit.clone(),
        ]);
        let slot = vstack().align(Align::Stretch);
        run.borrow().body.add(vstack().gap(4.0).align(Align::Stretch).kids([row, slot.clone()]));

        let mut sh = Shown {
            rev: e.rev,
            gutter: Some(name),
            body: Some(slot),
            mark: Some(mark),
            timer: Some(timer),
            run: Some(run),
            ..Default::default()
        };
        Self::apply_tool_state(&mut sh, &set, e, &sum, &stat, &hit);
        sh
    }

    fn apply_tool_state(sh: &mut Shown, set: &Settings, e: &Entry, sum: &Node, stat: &Node, hit: &Node) {
        sh.start = e.start;
        sh.end = e.end;
        sh.tick_timer();
        if e.failed {
            if let Some(g) = &sh.gutter {
                g.set_color("$stFail");
            }
            if let Some(m) = &sh.mark {
                m.set(set, IC_FAIL, "$stFail");
            }
            if let Some(run) = &sh.run {
                run.borrow_mut().failed = true;
                Self::unfold_run(run);
            }
        } else if !e.detail.is_empty() || e.rev > 0 {
            if let Some(m) = &sh.mark {
                m.set(set, IC_CHECK, "$stReady");
            }
        } else if let Some(m) = &sh.mark {
            m.set(set, IC_LOADER, "$stWork");
        }
        if !e.diff.is_empty() {
            let (added, deleted) = diff_totals(&e.diff);
            let w = text_w(&diff_stat(added, deleted), 11.0, true) + 4.0;
            stat.set_spans(stat_spans(added, deleted)).w(w);
            sum.anchor(A::new().left(84.0).right(60.0 + w + 10.0).center_y(0.0));
            hit.tip("Show the change");
        }
        if e.failed && !sh.open && !e.detail.is_empty() {
            Self::show_detail(sh, e);
        }
    }

    fn fold_run(run: &Rc<RefCell<ToolRun>>) {
        let mut r = run.borrow_mut();
        if r.tools.len() < 3 || r.failed || r.folded {
            return;
        }
        r.head_l.set_text(fold_label(&r.tools));
        r.body.remove();
        r.node.add(r.head.clone());
        r.folded = true;
    }

    fn unfold_run(run: &Rc<RefCell<ToolRun>>) {
        let mut r = run.borrow_mut();
        if !r.folded {
            return;
        }
        r.head.remove();
        r.node.add(r.body.clone());
        r.folded = false;
    }

    fn refresh_entry(this: &Rc<RefCell<Self>>, idx: usize, e: &Entry) {
        if e.kind == EntryKind::Widget && !this.borrow().shown[idx].wid.is_empty() {
            FocusView::refresh_widget(this, idx, e);
            return;
        }
        let mut f = this.borrow_mut();
        let set = (f.ui.get_settings)();
        let sh = &mut f.shown[idx];
        sh.rev = e.rev;
        if e.kind != EntryKind::Tool {
            return;
        }
        sh.start = e.start;
        sh.end = e.end;
        sh.tick_timer();
        if e.failed {
            if let Some(g) = &sh.gutter {
                g.set_color("$stFail");
            }
            if let Some(m) = &sh.mark {
                m.set(&set, IC_FAIL, "$stFail");
            }
            if let Some(run) = &sh.run {
                run.borrow_mut().failed = true;
                Self::unfold_run(run);
            }
        } else if !e.detail.is_empty() || e.rev > 0 {
            if let Some(m) = &sh.mark {
                m.set(&set, IC_CHECK, "$stReady");
            }
        } else if let Some(m) = &sh.mark {
            m.set(&set, IC_LOADER, "$stWork");
        }
        if e.failed && !sh.open && !e.detail.is_empty() {
            Self::show_detail(sh, e);
        }
    }

    /// Go `(*focusView).toggle`.
    pub fn toggle(this: &Rc<RefCell<Self>>, i: usize) {
        let mut f = this.borrow_mut();
        if i >= f.shown.len() {
            return;
        }
        if f.shown[i].open {
            if let Some(d) = f.shown[i].detail.take() {
                d.remove();
            }
            f.shown[i].open = false;
            return;
        }
        let es = f.agent.snapshot().entries;
        let Some(e) = es.get(i) else { return };
        Self::show_detail(&mut f.shown[i], e);
    }

    fn show_detail(sh: &mut Shown, e: &Entry) {
        if e.detail.is_empty() {
            return;
        }
        let trimmed = trim_lines(&e.detail, 14, 1600);
        let spans: Vec<Span> = trimmed
            .split('\n')
            .map(|ln| Span::new(format!("{ln}\n")).mono().color(detail_color(ln, e.failed)))
            .collect();
        let detail = hstack().kids([
            panel().w(76.0),
            vstack()
                .pad(8.0)
                .bg("$codeBg")
                .radius(6.0)
                .align(Align::Stretch)
                .fill(1.0)
                .kids([rich_text(spans).font_size(11.0).selectable()]),
        ]);
        if let Some(body) = &sh.body {
            body.add(detail.clone());
        }
        sh.detail = Some(detail);
        sh.open = true;
        sh.is_diff = false;
    }

    fn show_queued(this: &Rc<RefCell<Self>>, qs: &[Queued], st: State) {
        let key = format!("{qs:?}|{}", queued_note(st));
        {
            let mut f = this.borrow_mut();
            if key == f.queued_key {
                return;
            }
            f.queued_key = key;
            if f.editing != 0 && !qs.iter().any(|q| q.id == f.editing) {
                f.editing = 0;
                f.say("");
            }
            f.pend.clear();
            f.pend.pad(if qs.is_empty() { 0.0 } else { 28.0 });
        }
        for q in qs {
            let id = q.id;
            let (who, text) = match q.from.as_str() {
                "dispatcher" => ("Dispatcher", q.text.clone()),
                "switchboard" => (
                    "Switchboard",
                    q.text.strip_prefix("[switchboard]").unwrap_or(&q.text).trim().to_string(),
                ),
                "widget" => ("You", widget_event_label(&q.text)),
                other if other.starts_with("script:") => ("Script", q.text.clone()),
                other if other.starts_with(SESSION_ORIGIN) => ("Session", q.text.clone()),
                _ => ("You", q.text.clone()),
            };
            let (agent, clear_fn, send_now_fn) = {
                let f = this.borrow();
                (f.agent.clone(), f.ui.clear_queued.clone(), f.ui.send_now_images.clone())
            };
            let send_now_tip = format!("Interrupt the turn and deliver pending messages now ({SHIFT_LABEL}{MOD_LABEL}E)");
            let actions = if q.from == "widget" {
                let a1 = agent.clone();
                let cf = clear_fn.clone();
                let a2 = agent.clone();
                let sn = send_now_fn.clone();
                hstack().gap(6.0).align(Align::Center).kids([
                    button("Clear")
                        .tip("Drop it; the widget can be answered again")
                        .on_click(move || {
                            let cf = cf.clone();
                            let a = a1.clone();
                            std::thread::spawn(move || cf(a, id));
                        }),
                    button("Send now").tip(send_now_tip).on_click(move || {
                        let sn = sn.clone();
                        let a = a2.clone();
                        std::thread::spawn(move || sn(a, String::new(), Vec::new()));
                    }),
                ])
            } else if q.editing {
                let this2 = this.clone();
                hstack().gap(6.0).align(Align::Center).kids([
                    label("Editing in the message box").font_size(12.0).color("$inkFaint"),
                    button("Cancel")
                        .tip("Keep the original text (Esc)")
                        .on_click(move || FocusView::cancel_edit(&this2)),
                ])
            } else {
                let this2 = this.clone();
                let a1 = agent.clone();
                let cf = clear_fn.clone();
                let a2 = agent.clone();
                let sn = send_now_fn.clone();
                hstack().gap(6.0).align(Align::Center).kids([
                    button("Edit")
                        .tip(format!("Change it before it is delivered ({MOD_LABEL}E edits the newest)"))
                        .on_click(move || FocusView::edit(&this2, id)),
                    button("Clear").tip("Drop it without delivering it").on_click(move || {
                        let cf = cf.clone();
                        let a = a1.clone();
                        std::thread::spawn(move || cf(a, id));
                    }),
                    button("Send now").tip(send_now_tip).on_click(move || {
                        let sn = sn.clone();
                        let a = a2.clone();
                        std::thread::spawn(move || sn(a, String::new(), Vec::new()));
                    }),
                ])
            };

            let content = vstack().gap(8.0).fill(1.0).align(Align::Stretch);
            if !q.images.is_empty() {
                content.add(thumbs(&q.images));
            }
            content.kids([
                rich_text([Span::new(&text)]).font_size(14.0).italic().color("$inkDim").selectable(),
                label(queued_note(st)).font_size(12.0).color("$inkFaint"),
                actions,
            ]);
            this.borrow().pend.add(hstack().gap(12.0).kids([
                vstack().gap(3.0).w(72.0).kids([
                    label(who).font_size(12.0).weight(600).color("$inkDim"),
                    label("Pending").font_size(11.0).weight(600).color("$stNeed"),
                ]),
                content,
            ]));
        }
    }

    fn build_card(this: &Rc<RefCell<Self>>, s: &Snapshot) {
        let close_stale = {
            let mut f = this.borrow_mut();
            f.card.clear();
            f.cmd_cut = false;
            if let Some(dlg) = &f.ask_dlg {
                if (f.ui.is_dialog_open)(dlg) && s.pending.first().map(|p| p.req_id.as_str()) != Some(&f.asked) {
                    Some(f.ui.close_dialog.clone())
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(close) = close_stale {
            close();
        }
        if s.state == State::Waiting {
            FocusView::wait_card(this, s);
            return;
        }
        if s.state != State::NeedsYou || s.pending.is_empty() {
            this.borrow().card.h(0.0);
            return;
        }
        let p = s.pending[0].clone();
        if let Some(c) = &s.meta.cloud {
            let url = c.url.clone();
            let open = this.borrow().ui.open_link.clone();
            let text = if p.tool.is_empty() {
                format!("Needs you on claude.ai: {}", p.summary).trim_end_matches(": ").to_string()
            } else {
                format!("Wants to {} on claude.ai", plain_tool(&p.tool, &p.summary))
            };
            this.borrow().card.h(56.0).kids([
                panel().w(3.0).bg("$stNeed").anchor(A::new().left(0.0).top(0.0).bottom(0.0)),
                label(clip(&text, 110))
                    .font_size(13.0)
                    .weight(600)
                    .color("$stNeed")
                    .anchor(A::new().left(24.0).right(200.0).center_y(0.0)),
                button("Open on claude.ai")
                    .primary()
                    .tip("Only claude.ai can answer a cloud session's prompt")
                    .anchor(A::new().right(20.0).center_y(0.0))
                    .on_click(move || open(&url)),
            ]);
            return;
        }
        if !p.questions.is_empty() || p.tool == "ExitPlanMode" {
            let name = this.borrow().name_str();
            let lbl = if p.tool == "ExitPlanMode" {
                format!("{name} has a plan for you to review.")
            } else {
                format!("{name} has a question.")
            };
            let this2 = this.clone();
            let p2 = p.clone();
            this.borrow().card.h(56.0).kids([
                label(lbl)
                    .font_size(13.0)
                    .weight(600)
                    .color("$stNeed")
                    .anchor(A::new().left(24.0).center_y(0.0)),
                button("Show")
                    .primary()
                    .anchor(A::new().right(20.0).center_y(0.0))
                    .on_click(move || FocusView::ask(&this2, &p2)),
            ]);
            if this.borrow().asked != p.req_id {
                FocusView::ask(this, &p);
            }
            return;
        }

        let mut detail = p.summary.clone();
        if p.tool == "Bash" {
            if let Some(c) = p.input.get("command").and_then(Value::as_str) {
                detail = c.to_string();
            }
        }
        if p.tool == "save_script" {
            if let Some(c) = p.input.get("script").and_then(Value::as_str) {
                detail = format!("{}\n\n{c}", p.summary);
            }
        }

        let deny_lbl = deny_label();
        let allow_lbl = allow_label();
        let always_lbl = always_label();
        let can_proj = can_allow_project(&s.meta, &p);
        let mut labels = vec![deny_lbl.as_str(), allow_lbl.as_str()];
        if p.can_always {
            labels.push(always_lbl.as_str());
        }
        if can_proj {
            labels.push(PROJECT_LABEL);
        }
        let buttons_w = (labels.len().saturating_sub(1) as f64) * 6.0
            + labels.iter().map(|l| button_w(l)).sum::<f64>();

        let (lead, pane_w, expanded, agent, ui) = {
            let f = this.borrow();
            (
                format!("{} wants to {}", f.name_str(), plain_tool(&p.tool, "")),
                f.pane_w(),
                f.expanded == p.req_id,
                f.agent.clone(),
                f.ui.clone(),
            )
        };
        let room = pane_w - 20.0 - 16.0 - 12.0 - text_w(&lead, 13.0, false) - 12.0 - 40.0 - buttons_w;
        let (chip, h, cut) = fit_command(&detail, room, expanded);
        this.borrow_mut().cmd_cut = cut;

        let mut left = vec![
            icon(IC_HAND, 16.0, "$stNeed"),
            label(&lead).font_size(13.0).weight(600).color("$stNeed"),
            chip,
        ];
        if cut {
            let this2 = this.clone();
            let req = p.req_id.clone();
            left.push(
                button("Show all")
                    .tip(format!("Show the whole command. A and {SHIFT_LABEL}A wait until you have seen it."))
                    .on_click(move || {
                        this2.borrow_mut().expanded = req.clone();
                        let snap = this2.borrow().agent.snapshot();
                        FocusView::build_card(&this2, &snap);
                    }),
            );
        }

        let ans_fn = ui.answer_pending.clone();
        let deny_btn = button(&deny_lbl).on_click({
            let af = ans_fn.clone();
            let a = agent.clone();
            let id = p.req_id.clone();
            move || af(a.clone(), id.clone(), false, false, None)
        });
        let allow_btn = button(&allow_lbl).primary().on_click({
            let af = ans_fn.clone();
            let a = agent.clone();
            let id = p.req_id.clone();
            move || af(a.clone(), id.clone(), true, false, None)
        });
        let always_btn = if p.can_always {
            button(&always_lbl)
                .tip(always_rule(&s.meta.provider, &p))
                .on_click({
                    let af = ans_fn.clone();
                    let a = agent.clone();
                    let id = p.req_id.clone();
                    move || af(a.clone(), id.clone(), true, true, None)
                })
        } else {
            panel().w(0.0)
        };
        let proj_btn = if can_proj {
            let path = project_settings_path(&s.meta);
            let allow_proj = ui.allow_project.clone();
            let af = ans_fn.clone();
            let a = agent.clone();
            let p_clone = p.clone();
            button(PROJECT_LABEL)
                .tip(format!(
                    "Allow this in every Claude session in the project. Saves the rule to {}.",
                    short_path(&path)
                ))
                .on_click(move || {
                    if let Err(err) = allow_proj(a.clone(), p_clone.clone()) {
                        {
                            let mut inner = a.mu.lock();
                            inner.add_entry(Entry {
                                kind: EntryKind::Note,
                                text: format!("Could not save the rule for the project: {err}. Allowed it for this session."),
                                ..Default::default()
                            });
                        }
                        a.changed();
                        af(a.clone(), p_clone.req_id.clone(), true, true, None);
                    }
                })
        } else {
            panel().w(0.0)
        };

        let right = vstack()
            .gap(6.0)
            .align(Align::End)
            .anchor(A::new().right(20.0).center_y(0.0))
            .kids([hstack()
                .gap(6.0)
                .align(Align::Center)
                .kids([deny_btn, proj_btn, always_btn, allow_btn])]);
        let mut right_h = 28.0;
        if p.can_always {
            let cols = ((buttons_w / (RULE_FONT * MONO_EM)) as isize).max(12) as usize;
            let (lines, _) = wrap_command(&always_rule(&s.meta.provider, &p), cols, 0);
            right_h += 6.0 + lines.len() as f64 * RULE_LINE_H;
            right.add(
                label(lines.join("\n"))
                    .font_size(RULE_FONT)
                    .mono()
                    .color("$inkFaint")
                    .wrap()
                    .w(buttons_w),
            );
        }
        this.borrow().card.h((64.0 + h - 24.0).max(right_h + 28.0)).kids([
            panel().w(3.0).bg("$stNeed").anchor(A::new().left(0.0).top(0.0).bottom(0.0)),
            hstack()
                .gap(12.0)
                .align(Align::Start)
                .anchor(A::new().left(20.0).right(buttons_w + 40.0).center_y(0.0))
                .kids(left),
            right,
        ]);
    }

    fn wait_card(this: &Rc<RefCell<Self>>, s: &Snapshot) {
        let f = this.borrow();
        let a = f.agent.clone();
        let cancel = f.ui.cancel_wait.clone();
        let resume = f.ui.resume_now.clone();
        let a1 = a.clone();
        let a2 = a;
        f.card.h(56.0).kids([
            panel().w(3.0).bg("$stNeed").anchor(A::new().left(0.0).top(0.0).bottom(0.0)),
            label(format!(
                "{} hit its usage limit. Switchboard resumes it at {}.",
                f.name_str(),
                resume_label(s.meta.resume_at, clock::now())
            ))
            .font_size(13.0)
            .weight(600)
            .color("$stNeed")
            .anchor(A::new().left(24.0).center_y(0.0)),
            hstack()
                .gap(8.0)
                .align(Align::Center)
                .anchor(A::new().right(20.0).center_y(0.0))
                .kids([
                    button("Stop waiting")
                        .tip("Leave it Ready; nothing is sent")
                        .on_click(move || {
                            let c = cancel.clone();
                            let a = a1.clone();
                            std::thread::spawn(move || c(a));
                        }),
                    button("Resume now")
                        .primary()
                        .tip("Send the continue message now")
                        .on_click(move || {
                            let r = resume.clone();
                            let a = a2.clone();
                            std::thread::spawn(move || r(a));
                        }),
                ]),
        ]);
    }

    /// Go `(*focusView).ask`: opens either the ExitPlanMode plan review dialog or the multi-question AskForm dialog.
    pub fn ask(this: &Rc<RefCell<Self>>, p: &Arc<Pending>) {
        let (name, agent, ui) = {
            let mut f = this.borrow_mut();
            f.asked = p.req_id.clone();
            (f.name_str(), f.agent.clone(), f.ui.clone())
        };
        if p.tool == "ExitPlanMode" {
            let plan = p.input.get("plan").and_then(Value::as_str).unwrap_or("");
            let meta = agent.snapshot().meta;
            let spans = (ui.render_markdown)(&meta, plan);
            let open_link = ui.open_link.clone();
            let close1 = ui.close_dialog.clone();
            let close2 = ui.close_dialog.clone();
            let ans1 = ui.answer_pending.clone();
            let ans2 = ui.answer_pending.clone();
            let a1 = agent.clone();
            let a2 = agent;
            let id1 = p.req_id.clone();
            let id2 = p.req_id.clone();
            let d = dialog("Review the plan").card_size(720.0, 560.0).kids([
                scroll()
                    .anchor(A::new().left(20.0).right(20.0).top(12.0).bottom(64.0))
                    .kids([vstack()
                        .align(Align::Stretch)
                        .anchor(A::new().left(0.0).right(0.0).top(0.0))
                        .kids([link_text(spans, move |act| open_link(act)).font_size(14.0).selectable()])]),
                hstack()
                    .gap(8.0)
                    .anchor(A::new().right(20.0).bottom(18.0))
                    .kids([
                        button("Keep planning").on_click(move || {
                            close1();
                            ans1(a1.clone(), id1.clone(), false, false, None);
                        }),
                        button("Approve").primary().on_click(move || {
                            close2();
                            ans2(a2.clone(), id2.clone(), true, false, None);
                        }),
                    ]),
            ]);
            (ui.show_dialog)(d.clone());
            this.borrow_mut().ask_dlg = Some(d);
            return;
        }

        let form = Rc::new(RefCell::new(AskForm::new(p.questions.clone())));
        let send = button("Answer");
        let all_cards: Rc<RefCell<Vec<Vec<OptionCard>>>> = Rc::new(RefCell::new(Vec::new()));
        let fields: Rc<RefCell<Vec<Node>>> = Rc::new(RefCell::new(Vec::new()));

        let sync_ui: Rc<dyn Fn()> = {
            let form = form.clone();
            let all_cards = all_cards.clone();
            let send = send.clone();
            Rc::new(move || {
                let f = form.borrow();
                for (qi, cards) in all_cards.borrow().iter().enumerate() {
                    for c in cards {
                        c.set(f.picked(qi, &c.label));
                    }
                }
                let ready = f.ready();
                send.set_prop("primary", ready).set_prop("default", ready);
            })
        };

        let do_submit: Rc<dyn Fn()> = {
            let form = form.clone();
            let close = ui.close_dialog.clone();
            let ans = ui.answer_pending.clone();
            let a = agent.clone();
            let req = p.req_id.clone();
            Rc::new(move || {
                if let Some(answers) = form.borrow_mut().submit() {
                    close();
                    ans(a.clone(), req.clone(), true, false, Some(answers));
                }
            })
        };

        let list = vstack()
            .gap(10.0)
            .align(Align::Stretch)
            .anchor(A::new().left(0.0).right(30.0).top(0.0));
        let mut h = 120.0;
        for (qi, q) in p.questions.iter().enumerate() {
            if qi > 0 {
                list.add(panel().h(8.0));
                h += 18.0;
            }
            if !q.header.is_empty() {
                list.add(label(q.header.to_uppercase()).font_size(11.0).weight(650).color("$inkFaint"));
                h += 24.0;
            }
            let open_q = ui.open_link.clone();
            list.add(link_text(link_spans(Span::new(&q.question).bold()), move |act| open_q(act)).font_size(14.0));
            h += wrap_lines(&q.question, 14.0, ASK_TEXT_W + 40.0).len() as f64 * 20.0 + 10.0;
            let mut cards = Vec::new();
            for o in &q.options {
                let lbl = o.label.clone();
                let form_p = form.clone();
                let fields_p = fields.clone();
                let sync_p = sync_ui.clone();
                let open_o = ui.open_link.clone();
                let c = OptionCard::new(
                    o,
                    q.multi_select,
                    move |act| open_o(act),
                    move || {
                        let cleared = form_p.borrow_mut().pick(qi, &lbl);
                        if cleared {
                            if let Some(fld) = fields_p.borrow().get(qi) {
                                fld.set_value_now("");
                            }
                        }
                        sync_p();
                    },
                );
                h += c.h + 10.0;
                list.add(c.node.clone());
                cards.push(c);
            }
            all_cards.borrow_mut().push(cards);
            let other = text_field("").placeholder("Or type an answer");
            {
                let form_t = form.clone();
                let sync_t = sync_ui.clone();
                other.on_input(move |s| {
                    form_t.borrow_mut().typed(qi, s);
                    sync_t();
                });
            }
            {
                let do_sub = do_submit.clone();
                other.on_submit(move |_| do_sub());
            }
            fields.borrow_mut().push(other.clone());
            list.add(other);
            h += 40.0;
        }
        {
            let do_sub = do_submit.clone();
            send.on_click(move || do_sub());
        }
        let ready = form.borrow().ready();
        send.set_prop("primary", ready).set_prop("default", ready);

        let skip_btn = button("Skip").tip("Decline to answer").on_click({
            let close = ui.close_dialog.clone();
            let ans = ui.answer_pending.clone();
            let a = agent;
            let req = p.req_id.clone();
            move || {
                close();
                ans(a.clone(), req.clone(), false, false, None);
            }
        });
        let d = dialog(format!("{name} is asking")).card_size(ASK_W, h.min(680.0)).kids([
            scroll()
                .anchor(A::new().left(20.0).right(10.0).top(12.0).bottom(64.0))
                .kids([list]),
            hstack()
                .gap(8.0)
                .anchor(A::new().right(20.0).bottom(18.0))
                .kids([skip_btn, send]),
        ]);
        (ui.show_dialog)(d.clone());
        this.borrow_mut().ask_dlg = Some(d);
        (ui.set_ask_send)(Some(do_submit));
    }

    pub fn restyle(&mut self, set: &Settings) {
        if let Some(bar) = self.bar.take() {
            bar.remove();
        }
        self.icon.retint(set);
        self.activity_fx.retint(set);
        let Some(st) = self.state else { return };
        if st != State::Working && st != State::Starting {
            return;
        }
        let rgb = token_rgb_for(set, state_token(st));
        let bar = shader(
            FX::new(BAR_FRAG)
                .animate(true)
                .uniform("tintR", rgb[0])
                .uniform("tintG", rgb[1])
                .uniform("tintB", rgb[2])
                .uniform("u_fps", MOTION_FPS as f64),
        )
        .h(2.0)
        .anchor(A::new().left(0.0).right(0.0).top(0.0));
        self.status_bar.add(bar.clone());
        self.bar = Some(bar);
    }

    /// Go `(*focusView).tickClock`.
    pub fn tick_clock(&self) {
        for sh in &self.shown {
            if sh.end.is_zero() {
                sh.tick_timer();
            }
        }
        for w in &self.work_timers {
            let d = clock::now().0.signed_duration_since(w.start.0).to_std().unwrap_or(Duration::ZERO);
            w.label.set_text(elapsed(d));
        }
        let mut parts = Vec::new();
        if matches!(self.state, Some(State::Working | State::Starting | State::NeedsYou)) && !self.turn_from.is_zero() {
            let d = clock::now().0.signed_duration_since(self.turn_from.0).to_std().unwrap_or(Duration::ZERO);
            parts.push(elapsed(d));
        }
        let c = ctx_text(self.ctx_used, self.ctx_window);
        if !c.is_empty() {
            parts.push(c);
        }
        if !self.cost.is_empty() {
            parts.push(self.cost.clone());
        }
        self.clock_l.set_text(parts.join("  ·  "));
    }
}

// ---- View integration (`open_focus`, `show_focus`, `close_focus`, `FocusHooks`) ----

impl View {
    /// Port of Go `(v *View) openFocus(a *Agent)`.
    pub fn open_focus(&mut self, a: &Arc<Agent>) {
        if self.show_focus(a) && a.snapshot().state != State::NeedsYou {
            if let Some(fv) = self.focus.get::<FocusView>() {
                fv.borrow().composer.focus();
            }
        }
    }

    /// Port of Go `(v *View) showFocus(a *Agent) bool`.
    pub fn show_focus(&mut self, a: &Arc<Agent>) -> bool {
        if let Some(cur) = self.focus.get::<FocusView>() {
            if Arc::ptr_eq(&cur.borrow().agent, a) {
                return false;
            }
            FocusView::cancel_edit(&cur);
            cur.borrow().keep_draft();
            if let Some(w) = cur.borrow().web.clone() {
                w.borrow_mut().stop();
            }
            cur.borrow().node.remove();
            self.focus.clear();
        }
        self.close_dialog();
        self.set_compact(true);
        let ui = UiHost::from_view(self);
        let fv = FocusView::new(self.hub.clone(), a.clone(), ui);
        let fv_node = fv.borrow().node.clone();
        let composer = fv.borrow().composer.clone();
        self.focus.set_rc(fv.clone());
        self.sync_menus();
        if self.shell.is_none() {
            self.build_shell();
        }
        if let Some(holder) = &self.holder {
            holder.add(fv_node);
        }
        if let (Some(shell), Some(body)) = (&self.shell, &self.body) {
            if shell.parent().is_none() {
                body.add(shell.clone());
            }
        }
        caret_to_end(&composer);
        self.layout_rail();
        let snap = a.snapshot();
        FocusView::update(&fv, &snap);
        fv.borrow().ui.flush_pending(self);
        FocusView::measure_head(&fv);
        FocusView::load_finish(&fv);
        FocusView::arrive(&fv);
        if let Some(w) = self.hooks.wall.clone() {
            w.sync_idle(self);
        }
        true
    }

    /// Port of Go `(v *View) closeFocus()`.
    pub fn close_focus(&mut self) {
        let Some(cur) = self.focus.get::<FocusView>() else {
            return;
        };
        self.close_dialog();
        FocusView::depart(&cur);
        FocusView::cancel_edit(&cur);
        cur.borrow().keep_draft();
        if let Some(w) = cur.borrow().web.clone() {
            w.borrow_mut().stop();
        }
        let back = cur.borrow().archived;
        cur.borrow().node.remove();
        if let Some(shell) = &self.shell {
            shell.remove();
        }
        self.focus.clear();
        self.sync_menus();
        self.set_compact(false);
        if let Some(w) = self.hooks.wall.clone() {
            w.sync_idle(self);
            if back && !self.archived_open() {
                w.open_archived(self);
            }
        }
    }

    /// Port of Go `(v *View) largePaste(a *Agent)` (paste.go).
    pub fn large_paste(&mut self, a: &Arc<Agent>, text: &str) -> String {
        let size = sb_core::paste::megabytes(text.len());
        let m = a.snapshot().meta;
        if !m.host.is_empty() || m.cloud.is_some() {
            self.toast(&format!(
                "The paste is {size}. This session runs on another machine and can't read a file saved here, so nothing was pasted."
            ));
            return String::new();
        }
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        match sb_core::paste::save_paste(text, &stamp) {
            Ok(p) => sb_core::paste::paste_ref(&p.to_string_lossy(), text),
            Err(e) => {
                self.toast(&format!("Couldn't save the paste to a file: {e}"));
                String::new()
            }
        }
    }

    /// Port of Go `(v *View) setCompact(on bool)`.
    pub fn set_compact(&mut self, on: bool) {
        self.slim = on;
        let h = self.header_h(on);
        if self.ui_head_on {
            if let Some(park) = &self.ui_park {
                park.h(h);
            }
            return;
        }
        if let Some(header) = &self.header {
            header.h(h);
        }
        self.fit_header();
    }
}

/// Concrete `FocusHooks` implementation installed on `View` by `install_focus_hooks`.
pub struct DefaultFocusHooks;

/// Installs `DefaultFocusHooks` onto `View`.
pub fn install_focus_hooks(v: &mut View) {
    v.install_focus_hooks(Rc::new(DefaultFocusHooks));
}

impl FocusHooks for DefaultFocusHooks {
    fn open_focus(&self, v: &mut View, a: &Arc<Agent>) {
        v.open_focus(a);
    }

    fn show_focus(&self, v: &mut View, a: &Arc<Agent>) {
        v.show_focus(a);
    }

    fn close_focus(&self, v: &mut View) {
        v.close_focus();
    }

    fn focus_agent(&self, v: &View) -> Option<Arc<Agent>> {
        v.focus.get::<FocusView>().map(|fv| fv.borrow().agent.clone())
    }

    fn focus_update(&self, v: &mut View, snap: &Snapshot) {
        if let Some(fv) = v.focus.get::<FocusView>() {
            FocusView::update(&fv, snap);
            fv.borrow().ui.flush_pending(v);
        }
    }

    fn focus_arrive(&self, v: &mut View) {
        if let Some(fv) = v.focus.get::<FocusView>() {
            FocusView::arrive(&fv);
        }
    }

    fn focus_depart(&self, v: &mut View) {
        if let Some(fv) = v.focus.get::<FocusView>() {
            FocusView::depart(&fv);
        }
    }

    fn focus_drop_subs(&self, v: &mut View) {
        if let Some(fv) = v.focus.get::<FocusView>() {
            FocusView::drop_subs(&fv);
        }
    }

    fn focus_composer(&self, v: &View) -> Option<Node> {
        v.focus.get::<FocusView>().map(|fv| fv.borrow().composer.clone())
    }

    fn focus_top(&self, v: &View) -> Option<Node> {
        v.focus.get::<FocusView>().and_then(|fv| fv.borrow().top.clone())
    }

    fn focus_restyle(&self, v: &mut View, set: &Settings) {
        if let Some(fv) = v.focus.get::<FocusView>() {
            fv.borrow_mut().restyle(set);
        }
    }

    fn focus_tick_clock(&self, v: &mut View) {
        if let Some(fv) = v.focus.get::<FocusView>() {
            fv.borrow().tick_clock();
        }
    }

    fn focus_measure_head(&self, v: &mut View) {
        if let Some(fv) = v.focus.get::<FocusView>() {
            FocusView::measure_head(&fv);
        }
    }

    fn focus_load_finish(&self, v: &mut View) {
        if let Some(fv) = v.focus.get::<FocusView>() {
            FocusView::load_finish(&fv);
        }
    }

    fn focus_step_changes(&self, v: &mut View, dir: i32) -> bool {
        let Some(fv) = v.focus.get::<FocusView>() else {
            return false;
        };
        let Some(chg) = fv.borrow().chg.clone() else {
            return false;
        };
        if !chg.borrow().is_open() {
            return false;
        }
        ChangesPane::step(&chg, dir);
        true
    }

    fn focus_stop_web(&self, v: &mut View) {
        if let Some(fv) = v.focus.get::<FocusView>() {
            if let Some(w) = fv.borrow().web.clone() {
                w.borrow_mut().stop();
            }
        }
    }

    fn init_bar_picker(&self, v: &mut View) -> Option<Node> {
        let panel = BarPicker::new(v).borrow().panel.clone();
        Some(panel)
    }

    fn bar_pick_input(&self, v: &mut View, text: &str) {
        if let Some(p) = v.bar_pick.get::<BarPicker>() {
            p.borrow_mut().input(v, text);
        }
    }

    fn bar_pick_open(&self, v: &View, text: &str) -> bool {
        v.bar_pick
            .get::<BarPicker>()
            .is_some_and(|p| p.borrow().open(text))
    }

    fn bar_pick_tab(&self, v: &mut View, shift: bool, text: &str, caret: i32) -> bool {
        v.bar_pick
            .get::<BarPicker>()
            .is_some_and(|p| p.borrow_mut().tab(v, shift, text, caret))
    }

    fn bar_pick_clear(&self, v: &mut View) {
        if let Some(p) = v.bar_pick.get::<BarPicker>() {
            p.borrow_mut().show(v, Vec::new());
        }
    }

    fn init_cmd_tray(&self, v: &mut View) -> Option<Node> {
        let tray = Tray::new("$panel");
        let node = tray.borrow().box_node.clone();
        v.cmd_tray.set_rc(tray);
        Some(node)
    }

    fn cmd_tray_imgs(&self, v: &View) -> Vec<Image> {
        v.cmd_tray
            .get::<Tray>()
            .map(|t| t.borrow().imgs.clone())
            .unwrap_or_default()
    }

    fn cmd_tray_take(&self, v: &mut View) -> Vec<Image> {
        v.cmd_tray.get::<Tray>().map(|t| Tray::take(&t)).unwrap_or_default()
    }

    fn cmd_tray_restore(&self, v: &mut View, imgs: Vec<Image>) {
        if let Some(t) = v.cmd_tray.get::<Tray>() {
            t.borrow_mut().imgs = imgs;
            Tray::draw(&t);
        }
    }

    fn drop_files(&self, v: &mut View, files: Vec<caution::File>, x: f64, y: f64) {
        v.drop_files(files, x, y);
    }

    fn large_paste(&self, v: &mut View, a: &Arc<Agent>, text: &str) -> String {
        v.large_paste(a, text)
    }

    fn drop_term(&self, v: &mut View, a: &Arc<Agent>) {
        v.drop_term(a);
    }

    fn finish_changed(&self, v: &mut View, a: &Arc<Agent>, snap: &Snapshot) {
        v.finish_changed(a, snap);
    }

    fn bind_keys(&self, v: &mut View) {
        v.bind_wall_keys();
    }

    fn term_menus(&self, v: &View) -> Option<Vec<Menu>> {
        if !v.term_open() {
            return None;
        }
        let fv = v.focus.get::<FocusView>()?;
        let (uid, store) = {
            let f = fv.borrow();
            (f.agent.uid, f.ui.term_store.clone())
        };
        let menus = TermStore::term_menus(
            &store,
            uid,
            v.cb(|v| v.check_for_updates()),
            v.cb(|v| {
                if let Some(h) = v.hooks.settings.clone() {
                    h.open_settings(v);
                }
            }),
            v.cb(|v| v.set_menus()),
        );
        if menus.is_empty() { None } else { Some(menus) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(text: &str, multi: bool, opts: &[&str]) -> Question {
        Question {
            question: text.into(),
            multi_select: multi,
            options: opts.iter().map(|l| QuestionOption { label: l.to_string(), ..Default::default() }).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn ask_form_single_multi_and_typed() {
        let mut f = AskForm::new(vec![
            q("Towel?", false, &["Yes", "No"]),
            q("Snacks?", true, &["Peanuts", "Gin", "Tea"]),
        ]);
        assert!(!f.ready());
        assert_eq!(f.answer(1), NONE_SELECTED);
        assert!(!f.pick(0, "Yes"));
        assert!(f.ready());
        f.pick(0, "No");
        assert_eq!(f.answer(0), "No");
        f.pick(1, "Tea");
        f.pick(1, "Peanuts");
        assert_eq!(f.answer(1), "Peanuts, Tea", "picked labels come in option order");
        f.pick(1, "Tea");
        assert_eq!(f.answer(1), "Peanuts");
        f.typed(0, "  Always  ");
        assert!(!f.picked(0, "No"), "typing drops the picks");
        assert_eq!(f.answer(0), "Always");
        assert!(f.pick(0, "Yes"), "picking clears the typed answer");
        assert_eq!(f.answer(0), "Yes");
        f.typed(0, "   ");
        assert!(f.picked(0, "Yes"), "blank typing keeps the picks");
        let got = f.submit().unwrap();
        assert_eq!(got["Towel?"], "Yes");
        assert_eq!(got["Snacks?"], "Peanuts");
        assert!(f.submit().is_none(), "an answer is sent once");
    }

    #[test]
    fn ask_form_waits_for_every_question() {
        let mut f = AskForm::new(vec![q("A?", false, &["x"]), q("B?", false, &["y"])]);
        f.pick(0, "x");
        assert!(f.submit().is_none());
        f.typed(1, "free text");
        assert_eq!(f.submit().unwrap()["B?"], "free text");
    }

    #[test]
    fn helpers() {
        assert_eq!(clip("  a   b  c ", 10), "a b c");
        assert_eq!(clip("abcdef", 4), "abc…");
        assert_eq!(clip("abcdef", 1), "a…");
        assert_eq!(one_line(" first\nsecond"), "first …");
        assert_eq!(trim_lines("a\nb\nc\n", 2, 100), "a\nb\n…");
        assert_eq!(elapsed(Duration::from_millis(59_400)), "59s");
        assert_eq!(elapsed(Duration::from_millis(59_500)), "1m 00s");
        assert_eq!(elapsed(Duration::from_secs(3 * 3600 + 7 * 60)), "3h 07m");
        assert_eq!(tool_name("mcp__switchboard__show_widget"), "show_wi…");
        assert_eq!(tool_name("Bash"), "Bash");
        assert_eq!(effort_choices(&["low".into(), "high".into()], "high"), (vec!["low".into(), "high".into()], 1));
        assert_eq!(effort_choices(&["low".into()], ""), (vec!["Default".into(), "low".into()], 0));
        assert_eq!(fold_label(&["Read".into(), "Bash".into(), "Read".into()]), "3 steps  ·  Read, Bash  ›");
    }

    #[test]
    fn feed_windows_never_split_a_tool_run() {
        let tool = |i: usize| (140..=160).contains(&i);
        let (from, earlier) = feed_windows(250, tool);
        assert_eq!(from, 140);
        assert_eq!(earlier, vec![(0, 140)]);
        let (from, earlier) = feed_windows(50, |_| false);
        assert_eq!((from, earlier.len()), (0, 0));
        let (from, earlier) = feed_windows(600, |_| false);
        assert_eq!(from, 500);
        assert_eq!(earlier, vec![(300, 500), (100, 300), (0, 100)]);
        assert_eq!(more_label(500, 300).0, "Show 200 earlier");
    }

    #[test]
    fn wrap_lines_counts_like_go() {
        assert_eq!(wrap_lines("", 14.0, 100.0), vec![""]);
        assert_eq!(wrap_lines("a b\nc", 14.0, 1000.0), vec!["a b", "c"]);
        assert_eq!(wrap_lines("aaaa bbbb", 14.0, 70.0), vec!["aaaa", "bbbb"]);
    }

    #[test]
    fn focus_view_mounts_folds_tools_and_shows_permission_card() {
        let hub = Hub::new(BTreeMap::new(), "");
        let agent = Agent::new(
            Arc::downgrade(&hub),
            Meta { title: "Fix build".into(), cwd: "/tmp".into(), mode: "default".into(), ..Default::default() },
        );
        {
            let mut inner = agent.mu.lock();
            inner.state = State::NeedsYou;
            inner.entries = vec![
                Entry { kind: EntryKind::User, text: "Check files".into(), ..Default::default() },
                Entry { kind: EntryKind::Tool, tool: "Read".into(), text: "a.rs".into(), detail: "ok".into(), rev: 1, ..Default::default() },
                Entry { kind: EntryKind::Tool, tool: "Grep".into(), text: "foo".into(), detail: "ok".into(), rev: 1, ..Default::default() },
                Entry { kind: EntryKind::Tool, tool: "Bash".into(), text: "cargo test".into(), detail: "ok".into(), rev: 1, ..Default::default() },
                Entry { kind: EntryKind::Assistant, text: "Done!".into(), ..Default::default() },
            ];
            inner.pending = vec![Arc::new(Pending {
                req_id: "req1".into(),
                tool: "Bash".into(),
                summary: "cargo test".into(),
                can_always: true,
                ..Default::default()
            })];
        }
        let fv = FocusView::new(hub, agent, Rc::new(UiHost::default()));
        let f = fv.borrow();
        assert_eq!(f.title.prop_str("text").as_deref(), Some("Fix build"));
        assert_eq!(f.shown.len(), 5);
        let run = f.shown[1].run.as_ref().unwrap().borrow();
        assert!(run.folded);
        assert_eq!(run.head_l.prop_str("text").as_deref(), Some("3 steps  ·  Read, Grep, Bash  ›"));
        assert!(f.card.prop_f64("height").unwrap_or(0.0) > 50.0);
        assert_eq!(f.status_bar.prop_f64("height"), Some(0.0));
    }

    #[test]
    fn focus_view_opens_and_closes_subview() {
        let hub = Hub::new(BTreeMap::new(), "");
        let agent = Agent::new(
            Arc::downgrade(&hub),
            Meta { title: "Main".into(), cwd: "/tmp".into(), ..Default::default() },
        );
        let fv = FocusView::new(hub, agent, Rc::new(UiHost::default()));
        let sub = Sub { id: "s1".into(), kind: "agent".into(), desc: "Explore repo".into(), bg: true, ..Default::default() };
        let sv = SubView::open(&fv, sub).expect("opened subview");
        assert!(SubView::live(&sv));
        FocusView::drop_subs(&fv);
        assert!(!SubView::live(&sv));
        assert!(fv.borrow().subv.is_none());
    }

    #[test]
    fn focus_view_composer_clear_refusal_edit_and_windowing() {
        let hub = Hub::new(BTreeMap::new(), "");
        let agent = Agent::new(
            Arc::downgrade(&hub),
            Meta { title: "Work".into(), cwd: "/tmp".into(), ..Default::default() },
        );
        {
            let mut inner = agent.mu.lock();
            for i in 0..120 {
                inner.entries.push(Entry { kind: EntryKind::Assistant, text: format!("msg {i}"), ..Default::default() });
            }
            inner.enqueue("queued msg", "");
        }
        let fv = FocusView::new(hub, agent, Rc::new(UiHost::default()));
        assert_eq!(fv.borrow().from, 20);
        assert_eq!(fv.borrow().earlier.len(), 1);
        FocusView::show_earlier(&fv);
        assert_eq!(fv.borrow().from, 0);
        assert!(fv.borrow().earlier.is_empty());

        FocusView::send(&fv, "/clear");
        assert_eq!(fv.borrow().note.prop_str("text").as_deref(), Some("/clear is only available in the dispatcher."));

        FocusView::edit_newest(&fv);
        assert_eq!(fv.borrow().editing, 1);
        assert_eq!(fv.borrow().note.prop_str("text").as_deref(), Some("Editing a pending message. Enter saves it, Esc cancels."));
        FocusView::cancel_edit(&fv);
        assert_eq!(fv.borrow().editing, 0);
        assert_eq!(fv.borrow().note.prop_str("text").as_deref(), Some(""));
    }

    #[test]
    fn focus_view_ask_dialogs_and_wait_card() {
        let hub = Hub::new(BTreeMap::new(), "");
        let agent = Agent::new(
            Arc::downgrade(&hub),
            Meta { title: "Plan".into(), cwd: "/tmp".into(), ..Default::default() },
        );
        let shown_titles: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let mut host = UiHost::default();
        host.show_dialog = Rc::new({
            let shown_titles = shown_titles.clone();
            move |d| {
                shown_titles.borrow_mut().push(d.prop_str("title").unwrap_or_default());
            }
        });
        let fv = FocusView::new(hub, agent.clone(), Rc::new(host));

        let plan_p = Arc::new(Pending {
            req_id: "p1".into(),
            tool: "ExitPlanMode".into(),
            input: serde_json::Map::from_iter([("plan".into(), Value::String("Step 1".into()))]),
            ..Default::default()
        });
        FocusView::ask(&fv, &plan_p);
        assert_eq!(shown_titles.borrow().last().map(String::as_str), Some("Review the plan"));

        let ask_p = Arc::new(Pending {
            req_id: "p2".into(),
            tool: "AskUserQuestion".into(),
            questions: vec![q("Proceed?", false, &["Yes", "No"])],
            ..Default::default()
        });
        FocusView::ask(&fv, &ask_p);
        assert_eq!(shown_titles.borrow().last().map(String::as_str), Some("Claude is asking"));

        {
            let mut inner = agent.mu.lock();
            inner.state = State::Waiting;
            inner.meta.resume_at = clock::now();
        }
        let snap = agent.snapshot();
        FocusView::update(&fv, &snap);
        assert_eq!(fv.borrow().card.prop_f64("height"), Some(56.0));
    }

    #[test]
    fn view_focus_hooks_open_and_close_focus() {
        let hub = Hub::new(BTreeMap::new(), "");
        let agent = Agent::new(
            Arc::downgrade(&hub),
            Meta { title: "Session 1".into(), cwd: "/tmp".into(), ..Default::default() },
        );
        hub.mu.lock().agents.push(agent.clone());
        let vr = View::new(None, hub, false);
        vr.borrow_mut().install_focus_hooks(Rc::new(DefaultFocusHooks));
        vr.borrow_mut().open_focus(&agent);
        assert!(vr.borrow().focus.get::<FocusView>().is_some());
        assert!(vr.borrow().slim);
        vr.borrow_mut().close_focus();
        assert!(vr.borrow().focus.get::<FocusView>().is_none());
        assert!(!vr.borrow().slim);
    }

    #[test]
    fn focus_host_callbacks_do_not_panic_when_view_already_borrowed() {
        let hub = Hub::new(BTreeMap::new(), "");
        let vr = View::new(None, hub, false);
        let host = {
            let v = vr.borrow();
            UiHost::from_view(&v)
        };
        // Simulate a hotkey or View method holding &mut View while TermPane/ChangesPane
        // invokes sync_menus, restore_look, close_dialog, or show_dialog.
        let _held = vr.borrow_mut();
        (host.sync_menus)();
        (host.restore_look)();
        (host.close_dialog)();
        (host.show_dialog)(dialog("Test"));
    }
}
