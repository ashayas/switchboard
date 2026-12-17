//! Port of view.go: the root `View` struct, `ViewBridge` (`ViewSink` impl),
//! `ModuleSlot` / `ModuleMap` for sibling UI modules, shared small UI structs,
//! layout constants, and core shell helpers.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;
use std::rc::{Rc, Weak};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use caution::gfx::FontOpts;
use caution::{
    button, dialog, dock_panel, glass, grid, hstack, label, metrics_compact, panel, progress, px,
    rich_text, scroll, text_field, textarea, vstack, Align, Dock, GridCol, KeyRemover, Menu,
    MenuItem, Node, Pinned, Session, Span, A,
};
use sb_core::style::sound_need;
use sb_core::time::GoTime;
use sb_core::traits::{AgentRef, ViewSink};
use sb_core::{
    group_of, state_word, Agent, Cue, Draft, EntryKind, Hub, InstallLink, Limits, PrDraft,
    Settings, Snapshot, State, ThemeLook,
};

use crate::header::{
    brand_mark, new_session_button, spaced_text_w, APP_NAME, BRAND_GAP, HEADER_PAD_R, RIGHT_GAP,
    STAT_GAP, STAT_W,
};
use crate::icons::{icon_uri, inter_uri, mono_uri, state_token, StateMark, IC_SPARKLES};
use crate::look::theme_tokens_for;
use crate::markdown::{
    collapse_spans, link_text, markdown_spans, plain_spans, reflow_spans, span_text,
};
use crate::measure::{drawn_w, icon, kbd, kbd_w, text_w, wrap_lines};
use crate::menubar::answer_agent;
use crate::rail::{after_removal, RailRow};
use crate::toast::TOAST_GAP;
use crate::ui_slots::UiMount;

/// Handle to a session-thread `View` (`!Send`).
pub type ViewRef = Rc<RefCell<View>>;

/// Deferred session-thread callback scheduler (Go `v.later()`).
/// Accepts any `!Send` session-thread closure (capturing `Node`, `StateMark`, etc.)
/// by pinning it to the session thread via `Session::pin`.
pub type LaterFn = Rc<dyn Fn(Duration, Box<dyn FnOnce() + 'static>)>;

#[cfg(target_os = "macos")]
pub const MOD_LABEL: &str = "⌘";
#[cfg(not(target_os = "macos"))]
pub const MOD_LABEL: &str = "Ctrl+";

#[cfg(target_os = "macos")]
pub const SHIFT_LABEL: &str = "⇧";
#[cfg(not(target_os = "macos"))]
pub const SHIFT_LABEL: &str = "Shift+";

pub const WALL_PARK_H: f64 = 100000.0;
pub const TILE_W: f64 = 380.0;
pub const TILE_H: f64 = 138.0;
pub const WALL_PAD: f64 = 24.0;
pub const GAP: f64 = 14.0;
pub const CONSOLE_H: f64 = 76.0;
pub const BAR_PAD: f64 = 23.0;
pub const D_MSG_MAX: usize = 2;
pub const D_MSG_LINE: f64 = 17.0;
pub const D_MSG_PAD: f64 = 9.0;
pub const D_MSG_LEFT: f64 = 50.0;
pub const CLEAN_ICON_W: f64 = 28.0;

pub const MODES: [&str; 5] = [
    "default",
    "acceptEdits",
    "auto",
    "plan",
    "bypassPermissions",
];
pub const MODE_LABELS: [&str; 5] = [
    "Ask first",
    "Accept edits",
    "Auto",
    "Plan",
    "Bypass permissions",
];
pub const MODE_HELP: [&str; 5] = [
    "Asks before every edit and command.",
    "Edits files without asking and asks before commands.",
    "Claude decides what to ask about. Codex and Gemini treat this as Accept edits.",
    "Writes a plan for you to approve before it edits anything.",
    "Runs everything without asking.",
];
pub const BYPASS_WARNING: &str =
    "That includes deleting files and pushing code. Use it in a container or a throwaway checkout.";

/// Port of Go `fill()`.
pub fn fill() -> A {
    A::FILL
}

/// Port of Go `park(in)`.
pub fn park(inner: Node) -> Node {
    panel()
        .anchor(A {
            left: px(0.0),
            right: px(0.0),
            top: px(0.0),
            ..A::default()
        })
        .h(0.0)
        .clips()
        .kids([inner.anchor(A {
            left: px(0.0),
            right: px(0.0),
            ..A::default()
        })])
}

/// Port of Go `setKids(n, want)` (wall.go).
pub fn set_kids(n: &Node, want: &[Node]) {
    let keep: HashSet<Node> = want.iter().cloned().collect();
    for k in n.children() {
        if !keep.contains(&k) {
            k.remove();
        }
    }
    for (i, k) in want.iter().enumerate() {
        let kids = n.children();
        if i >= kids.len() || kids[i] != *k {
            n.insert(i, k.clone());
        }
    }
}

/// Port of Go `setKid(parent, n, on)` (header.go).
pub fn set_kid(parent: &Node, n: &Node, on: bool) {
    let attached = n.parent().as_ref() == Some(parent);
    if on && !attached {
        parent.add(n.clone());
    } else if !on && attached {
        n.remove();
    }
}

/// Port of Go `valueOf(n)` (view.go).
pub fn value_of(n: &Node) -> String {
    n.prop_str("value").unwrap_or_default()
}

/// Port of Go `caretToEnd(n)` (view.go).
pub fn caret_to_end(n: &Node) {
    let t = value_of(n);
    if !t.is_empty() {
        n.set_value_now(t);
    }
}

/// Port of Go `clip(s, n)` (view.go).
pub fn clip(s: &str, n: usize) -> String {
    let joined = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let r: Vec<char> = joined.chars().collect();
    if r.len() > n {
        let take = n.saturating_sub(1).max(1);
        let mut out: String = r[..take].iter().collect();
        out.push('…');
        return out;
    }
    joined
}

/// Port of Go `indexOf(xs, x)` (view.go).
pub fn index_of(xs: &[&str], x: &str) -> usize {
    xs.iter().position(|&y| y == x).unwrap_or(0)
}

/// Port of Go `colsFor(w, h)` (view.go).
pub fn cols_for(w: f64, _h: f64) -> i32 {
    let c = ((w - 2.0 * WALL_PAD + GAP) / (TILE_W + GAP)) as i32;
    c.clamp(1, 6)
}

/// Port of Go `gridCols(n)` (view.go).
pub fn grid_cols(n: i32) -> Vec<GridCol> {
    let count = n.max(0) as usize;
    vec![GridCol::fill(1.0).align(Align::Stretch); count]
}

// ---------------------------------------------------------------- ModuleSlot / ModuleMap

/// Typed opaque slot on `View` for state owned by a sibling UI module (`focus`, `newbar`,
/// `settings_view`, `mention`, `attach_view`, `idle`, `tour`, …).
///
/// Storing `Rc<RefCell<T>>` behind `Rc<dyn Any>` lets each UI worker define its own concrete
/// struct in its own module without editing `view.rs`, and lets `View` methods borrow `&mut View`
/// alongside a cloned `Rc<RefCell<T>>` without `RefCell` overlap.
#[derive(Clone, Default)]
pub struct ModuleSlot(Option<Rc<dyn Any>>);

impl ModuleSlot {
    pub fn set<T: 'static>(&mut self, val: T) -> Rc<RefCell<T>> {
        let rc = Rc::new(RefCell::new(val));
        self.0 = Some(rc.clone());
        rc
    }

    pub fn set_rc<T: 'static>(&mut self, rc: Rc<RefCell<T>>) {
        self.0 = Some(rc);
    }

    pub fn get<T: 'static>(&self) -> Option<Rc<RefCell<T>>> {
        self.0.clone()?.downcast::<RefCell<T>>().ok()
    }

    pub fn is_some(&self) -> bool {
        self.0.is_some()
    }

    pub fn is_none(&self) -> bool {
        self.0.is_none()
    }

    pub fn clear(&mut self) {
        self.0 = None;
    }

    pub fn ptr_eq<T: 'static>(&self, other: &Rc<RefCell<T>>) -> bool {
        self.get::<T>()
            .is_some_and(|rc| Rc::ptr_eq(&rc, other))
    }
}

/// Typed opaque map on `View` for per-agent / per-key state owned by a sibling UI module
/// (`tiles`, `terms`).
#[derive(Clone)]
pub struct ModuleMap<K: Eq + Hash>(HashMap<K, Rc<dyn Any>>);

impl<K: Eq + Hash> Default for ModuleMap<K> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<K: Eq + Hash> ModuleMap<K> {
    pub fn insert<T: 'static>(&mut self, k: K, val: T) -> Rc<RefCell<T>> {
        let rc = Rc::new(RefCell::new(val));
        self.0.insert(k, rc.clone());
        rc
    }

    pub fn insert_rc<T: 'static>(&mut self, k: K, rc: Rc<RefCell<T>>) {
        self.0.insert(k, rc);
    }

    pub fn get<T: 'static>(&self, k: &K) -> Option<Rc<RefCell<T>>> {
        self.0.get(k)?.clone().downcast::<RefCell<T>>().ok()
    }

    pub fn contains_key(&self, k: &K) -> bool {
        self.0.contains_key(k)
    }

    pub fn remove(&mut self, k: &K) -> bool {
        self.0.remove(k).is_some()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.0.keys()
    }

    pub fn values<T: 'static>(&self) -> Vec<Rc<RefCell<T>>> {
        self.0
            .values()
            .filter_map(|v| v.clone().downcast::<RefCell<T>>().ok())
            .collect()
    }
}

// ---------------------------------------------------------------- Shared small structs

/// Port of Go `wallSlot` (wall.go).
#[derive(Clone)]
pub struct WallSlot {
    pub box_: Node,
    pub gap: Node,
}

impl WallSlot {
    pub fn new() -> Self {
        Self {
            box_: vstack().gap(26.0).align(Align::Stretch),
            gap: panel().h(0.0),
        }
    }
}

impl Default for WallSlot {
    fn default() -> Self {
        Self::new()
    }
}

/// Port of Go `section` (wall.go).
#[derive(Clone)]
pub struct Section {
    pub key: String,
    pub title: String,
    pub head: Node,
    pub body: Node,
    pub count: Node,
    pub node: Node,
    pub more: Option<Node>,
    pub more_text: Option<Node>,
    pub slot: WallSlot,
    pub inbox: bool,
    pub shown: bool,
}

/// Port of Go `goalChip` (wall.go).
#[derive(Clone)]
pub struct GoalChip {
    pub node: Node,
    pub glass: Node,
    pub row: Node,
    pub count: Node,
    pub hand: Node,
    pub cost: Node,
    pub lead: Vec<Node>,
    pub tip: String,
    pub text: String,
    pub border: String,
    pub cost_text: String,
    pub w: f64,
}

/// Port of Go `filterSlot` (project.go).
#[derive(Clone, Default)]
pub struct FilterSlot {
    pub row: Option<Node>,
    pub key: String,
}

/// Port of Go `opSlot` (operator_wall.go).
#[derive(Clone)]
pub struct OpSlot {
    pub box_: Node,
    pub key: String,
    pub size: f64,
    pub clip: usize,
}

impl OpSlot {
    pub fn new(size: f64, clip_at: usize) -> Self {
        Self {
            box_: hstack(),
            key: String::new(),
            size,
            clip: clip_at,
        }
    }
}

/// Port of Go `tileFlag` (overlap.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TileFlag {
    pub glyph: String,
    pub text: String,
    pub color: String,
    pub tip: String,
}

/// Port of Go `flagRow` (overlap.go).
#[derive(Clone)]
pub struct FlagRow {
    pub box_: Node,
    pub key: String,
    pub w: f64,
}

impl FlagRow {
    pub fn new() -> Self {
        Self {
            box_: hstack().gap(6.0).align(Align::Center),
            key: String::new(),
            w: 0.0,
        }
    }
}

impl Default for FlagRow {
    fn default() -> Self {
        Self::new()
    }
}

/// Port of Go `sessionKey` (wall.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionKey {
    pub group: String,
    pub project: String,
    pub finished: GoTime,
}

/// Port of Go `spend` (agent.go).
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

    pub fn format_spend(&self) -> String {
        if self.unknown() {
            return "—".to_string();
        }
        let s = format!("${:.2}", self.known);
        if self.unknowns {
            format!("{s}+")
        } else {
            s
        }
    }
}

impl std::fmt::Display for Spend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.format_spend())
    }
}

/// Port of Go `archRow` (archive.go).
#[derive(Clone)]
pub struct ArchRow {
    pub node: Node,
    pub text: Node,
    pub where_: Node,
    pub snip: Node,
    pub left: Node,
    pub ago: Node,
    pub title: String,
    pub shown: String,
}

/// Port of Go `prDialog` (finish.go).
#[derive(Clone)]
pub struct PrDialog {
    pub a: Arc<Agent>,
    pub d: Node,
    pub sync: Rc<dyn Fn()>,
}

/// Port of Go `goalRecap` (recap.go).
#[derive(Clone, Debug, Default)]
pub struct GoalRecap {
    pub goal: String,
    pub cost: Spend,
    pub sessions: i32,
    pub files: i32,
    pub commits: i32,
    pub open: Vec<String>,
    pub failed: Vec<String>,
}

/// Port of Go `chipKey` (usage.go).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChipKey {
    pub label: String,
    pub used: f64,
    pub w: f64,
}

/// Port of Go `limitGauge` (usage.go).
#[derive(Clone)]
pub struct LimitGauge {
    pub box_: Node,
    pub name: Node,
    pub bar: Node,
    pub pct: Node,
    pub tip: String,
    pub color: String,
}

/// Port of Go `limitGroup` (usage.go).
#[derive(Clone)]
pub struct LimitGroup {
    pub name: Node,
    pub no_five: Node,
    pub no_week: Node,
    pub five: LimitGauge,
    pub week: LimitGauge,
    pub cells: Vec<Node>,
}

/// Port of Go `updateRun` (view.go).
#[derive(Clone, Default)]
pub struct UpdateRun {
    pub busy: bool,
    pub inline: bool,
    pub download: bool,
    pub title: String,
    pub pct: f64,
    pub tag: String,
    pub ready: bool,
    pub err: Option<String>,
    pub dlg: Option<Node>,
    pub bar: Option<Node>,
    pub pct_label: Option<Node>,
    pub box_: Option<Node>,
    pub ctl: Option<Node>,
    pub ready_dlg: Option<Node>,
    pub restart_btn: Option<Node>,
}

// ---------------------------------------------------------------- Subsystem hooks

/// Hooks installed by sibling UI modules so `View` can invoke wall/focus/settings/panels
/// functionality without circular dependencies or cross-worker edits to `view.rs`.
#[derive(Default)]
pub struct ViewHooks {
    pub wall: Option<Rc<dyn WallHooks>>,
    pub focus: Option<Rc<dyn FocusHooks>>,
    pub settings: Option<Rc<dyn SettingsHooks>>,
    pub panels: Option<Rc<dyn PanelHooks>>,
}

#[allow(unused_variables)]
pub trait WallHooks {
    fn build_wall(&self, v: &mut View) -> Node {
        let park = panel().h(WALL_PARK_H);
        let stack = vstack().gap(0.0).align(Align::Stretch);
        v.wall_park = Some(park);
        v.wall_stack = Some(stack.clone());
        stack
    }
    fn layout_wall(&self, v: &mut View) {}
    fn fill_wall(&self, v: &mut View, notes: &[Node]) {}
    fn build_empty(&self, v: &mut View) -> Node {
        vstack().kids([label("No sessions yet")])
    }
    fn fit_empty(&self, v: &mut View) {}
    fn add_tile(&self, v: &mut View, a: &Arc<Agent>) {}
    fn update_tile(&self, v: &mut View, a: &Arc<Agent>, snap: &Snapshot) {}
    fn render_tile_node(&self, v: &mut View, a: &Arc<Agent>, snap: &Snapshot) -> Option<(Node, Option<Node>, Option<Node>)> {
        None
    }
    fn tile_snap(&self, v: &View, a: &Arc<Agent>) -> Option<Snapshot> {
        None
    }
    fn tile_state(&self, v: &View, a: &Arc<Agent>) -> Option<State> {
        None
    }
    fn tile_restyle_all(&self, v: &mut View, set: &Settings) {}
    fn tile_tick_all(&self, v: &mut View) {}
    fn select_agent(&self, v: &mut View, a: &Arc<Agent>) {
        v.sel = Some(a.clone());
    }
    fn move_sel(&self, v: &mut View, dir: i32) {}
    fn next_waiting(&self, v: &mut View) {}
    fn filter_goal(&self, v: &mut View, goal: &str) {
        v.goal = goal.to_string();
    }
    fn display_agents(&self, v: &View) -> Vec<Arc<Agent>> {
        v.order.clone()
    }
    fn open_new(&self, v: &mut View) {}
    fn bar_open(&self, v: &View) -> bool {
        false
    }
    fn bar_refit(&self, v: &mut View) {}
    fn sync_idle(&self, v: &mut View) {}
    fn watch_idle(&self, v: &mut View) {}
    fn retint_idle(&self, v: &mut View) {}
    fn sync_projects(&self, v: &mut View) {}
    fn sync_operators(&self, v: &mut View) {}
    fn sync_operator_ui(&self, v: &mut View) {}
    fn filter_row(&self, v: &mut View, rail: bool) -> Option<Node> {
        None
    }
    fn route_operator(&self, v: &View, text: &str) -> String {
        text.to_string()
    }
    fn layout_goals(&self, v: &mut View) {}
    fn build_clean(&self, v: &mut View) {}
    fn clean_up(&self, v: &mut View) {}
    fn check_cleanup(&self, v: &mut View) {}
    fn check_recaps(&self, v: &mut View) {}
    fn draw_limits(&self, v: &mut View) {}
    fn measure_chip(&self, v: &mut View) {}
    fn draw_chip(&self, v: &mut View) -> Option<Node> {
        None
    }
    fn confirm_end(&self, v: &mut View, a: &Arc<Agent>) {}
    fn confirm_remove(&self, v: &mut View, a: &Arc<Agent>) {}
    fn confirm_goal_done(&self, v: &mut View, goal: &str, done: bool) {}
    fn open_archived(&self, v: &mut View) {}
    fn session_menu(&self, v: &View, a: &Arc<Agent>) -> Vec<caution::ContextItem> {
        Vec::new()
    }
}

#[allow(unused_variables)]
pub trait FocusHooks {
    fn open_focus(&self, v: &mut View, a: &Arc<Agent>) {}
    fn show_focus(&self, v: &mut View, a: &Arc<Agent>) {}
    fn close_focus(&self, v: &mut View) {}
    fn focus_agent(&self, v: &View) -> Option<Arc<Agent>> {
        None
    }
    fn focus_update(&self, v: &mut View, snap: &Snapshot) {}
    fn focus_arrive(&self, v: &mut View) {}
    fn focus_depart(&self, v: &mut View) {}
    fn focus_drop_subs(&self, v: &mut View) {}
    fn focus_composer(&self, v: &View) -> Option<Node> {
        None
    }
    fn focus_top(&self, v: &View) -> Option<Node> {
        None
    }
    fn focus_restyle(&self, v: &mut View, set: &Settings) {}
    fn focus_tick_clock(&self, v: &mut View) {}
    fn focus_measure_head(&self, v: &mut View) {}
    fn focus_load_finish(&self, v: &mut View) {}
    fn focus_step_changes(&self, v: &mut View, dir: i32) -> bool {
        false
    }
    fn focus_stop_web(&self, v: &mut View) {}
    fn init_bar_picker(&self, v: &mut View) -> Option<Node> {
        None
    }
    fn bar_pick_input(&self, v: &mut View, text: &str) {}
    fn bar_pick_open(&self, v: &View, text: &str) -> bool {
        false
    }
    fn bar_pick_tab(&self, v: &mut View, shift: bool, text: &str, caret: i32) -> bool {
        false
    }
    fn bar_pick_clear(&self, v: &mut View) {}
    fn init_cmd_tray(&self, v: &mut View) -> Option<Node> {
        None
    }
    fn cmd_tray_imgs(&self, v: &View) -> Vec<sb_core::Image> {
        Vec::new()
    }
    fn cmd_tray_take(&self, v: &mut View) -> Vec<sb_core::Image> {
        Vec::new()
    }
    fn cmd_tray_restore(&self, v: &mut View, imgs: Vec<sb_core::Image>) {}
    fn drop_files(&self, v: &mut View, files: Vec<caution::File>, x: f64, y: f64) {}
    fn large_paste(&self, v: &mut View, a: &Arc<Agent>, text: &str) -> String {
        String::new()
    }
    fn drop_term(&self, v: &mut View, a: &Arc<Agent>) {}
    fn term_menus(&self, v: &View) -> Option<Vec<caution::Menu>> {
        None
    }
    fn finish_changed(&self, v: &mut View, a: &Arc<Agent>, snap: &Snapshot) {}
    fn bind_keys(&self, v: &mut View) {}
}

#[allow(unused_variables)]
pub trait SettingsHooks {
    fn open_settings(&self, v: &mut View) {}
    fn settings_refresh(&self, v: &mut View, set: &Settings) {}
    fn settings_fit(&self, v: &mut View) {}
    fn settings_close(&self, v: &mut View) {}
    fn open_palette(&self, v: &mut View) {}
    fn open_shortcuts(&self, v: &mut View) {}
    fn report_problem(&self, v: &mut View) {}
    fn confirm_resume(&self, v: &mut View, list: Vec<Arc<Agent>>) {}
    fn show_link(&self, v: &mut View, link: sb_core::InstallLink) {}
    fn check_news(&self, v: &mut View) {}
}

#[allow(unused_variables)]
pub trait PanelHooks {
    fn show_script_ask(&self, v: &mut View, a: &Arc<Agent>, p: &Arc<sb_core::Pending>, code: &str) {}
    fn run_script_verb(&self, v: &mut View, text: &str) -> bool {
        false
    }
    fn bind_script_keys(&self, v: &mut View) {}
    fn overlay_script_slots(&self, v: &mut View, m: &mut UiMount, scripted: &[String]) {}
    fn draw_bar(&self, v: &mut View) {}
    fn run_command(&self, v: &mut View, name: &str) {}
    fn unblur(&self, v: &mut View) {}
    fn badges_for(&self, v: &View, a: &Arc<Agent>) -> Vec<TileFlag> {
        Vec::new()
    }
}

// ---------------------------------------------------------------- View

/// Port of Go `View` (view.go). Every Go field is present with its snake_case name.
/// Owned on the session thread inside `Rc<RefCell<View>>` (`ViewRef`).
pub struct View {
    pub me: Weak<RefCell<View>>,
    pub pinned: Option<Pinned<ViewRef>>,
    pub hooks: ViewHooks,

    pub s: Option<Session>,
    pub hub: Arc<Hub>,

    pub root: Option<Node>,
    pub body: Option<Node>,
    pub wall: Option<Node>,
    pub empty: Option<Node>,
    pub pr_open: Option<PrDialog>,
    pub pr_seen: HashMap<u64, PrDraft>,
    pub area: Option<Node>,
    pub field: Option<Node>,
    pub wall_stack: Option<Node>,
    pub wall_park: Option<Node>,
    pub goals: Option<Node>,
    pub ui_goals: Option<Node>,
    pub goal_chips: HashMap<String, GoalChip>,
    pub goal_lines: Vec<Node>,
    pub briefs: Option<Node>,
    pub brief_key: String,
    pub filter_slot: Option<WallSlot>,
    pub notes_slot: Option<WallSlot>,
    pub goals_slot: Option<WallSlot>,
    pub sections: Vec<Section>,
    pub stats: HashMap<String, Node>,
    pub console: Option<Node>,
    pub d_dot: Option<Node>,
    pub d_line: Option<Node>,
    pub d_actions: Option<Node>,
    pub cmd: Option<Node>,
    pub d_msg: Option<Node>,
    pub d_pick: Option<Node>,
    pub d_text: String,
    pub d_spans: Vec<Span>,
    pub d_width: f64,
    pub d_msg_h: f64,
    pub bar_h: f64,
    pub cmd_tray: ModuleSlot,
    pub tiles: ModuleMap<u64>,
    pub order: Vec<Arc<Agent>>,
    pub shown: Vec<Arc<Agent>>,
    pub sel: Option<Arc<Agent>>,
    pub native: bool,
    pub header: Option<Node>,
    pub stats_row: Option<Node>,
    pub compact: Option<Node>,
    pub spent_stat: Option<Node>,
    pub goal: String,
    pub done_filter: bool,
    pub done_screen: Option<Node>,
    pub done_list: Option<Node>,
    pub arch_screen: Option<Node>,
    pub arch_list: Option<Node>,
    pub arch_left: HashMap<u64, String>,
    pub arch_checked: HashMap<u64, bool>,
    pub arch_rows: HashMap<u64, ArchRow>,
    pub arch_empty: Option<Node>,
    pub arch_field: Option<Node>,
    pub arch_query: String,
    pub empty_arch: Option<Node>,
    pub empty_arch_label: String,
    pub focus: ModuleSlot,
    pub shell: Option<Node>,
    pub holder: Option<Node>,
    pub rail_list: Option<Node>,
    pub project: String,
    pub host_only: String,
    pub proj_names: Vec<String>,
    pub rail_filt: FilterSlot,
    pub wall_filt: FilterSlot,
    pub op_only: String,
    pub op_key: String,
    pub op_menus: bool,
    pub bar_pick: ModuleSlot,
    pub limits_box: Option<Node>,
    pub update_box: Option<Node>,
    pub update_btn: Option<Node>,
    pub update_pick: Option<Node>,
    pub head_mark: Option<Node>,
    pub upd: UpdateRun,
    pub rows: HashMap<u64, RailRow>,
    pub dialog: Option<Node>,
    pub bar: ModuleSlot,
    pub blurred: Vec<Node>,
    pub bar_body_w: f64,
    pub bar_body_h: f64,
    pub settings: ModuleSlot,
    pub ask_send: Option<Rc<dyn Fn()>>,
    pub bar_key: String,
    pub cols: i32,
    pub set: Settings,
    pub d_pend: String,
    pub d_state0: Option<State>,
    pub last_pick: Option<Instant>,
    pub last_pick_x: f64,
    pub last_pick_y: f64,
    pub ui: Option<UiMount>,
    pub ui_cur: Option<serde_json::Map<String, serde_json::Value>>,
    pub ui_limits: BTreeMap<String, Limits>,
    pub ui_bar: Option<Node>,
    pub ui_park: Option<Node>,
    pub rule: Option<Node>,
    pub ui_note: Option<Node>,
    pub script_keys: Vec<KeyRemover>,
    pub script_asked: String,
    pub head_brand: Option<Node>,
    pub head_right: Option<Node>,
    pub empty_go: Option<Node>,
    pub empty_agents: Option<Node>,
    pub empty_body: Option<Node>,
    pub empty_top: Option<Node>,
    pub empty_icon: Option<Node>,
    pub empty_wide: Vec<Node>,
    pub empty_cards: Vec<[Node; 2]>,
    pub empty_icon_on: bool,
    pub ui_head_on: bool,
    pub ui_head: Option<Node>,
    pub fullscreen: bool,
    pub slim: bool,
    pub terms: ModuleMap<u64>,
    pub term_size: f64,
    pub term_look: String,
    pub term_menu: bool,
    pub win_title: String,
    pub head_title: Option<Node>,
    pub new_btn: Option<Node>,
    pub clean_btn: Option<Node>,
    pub clean_pick: Option<Node>,
    pub toast_box: Option<Node>,
    pub clean_icon: Option<StateMark>,
    pub cleanable: bool,
    pub clean_busy: bool,
    pub look: ThemeLook,
    pub look_set: Settings,
    pub backdrop: Option<Node>,
    pub overlay: Option<Node>,
    pub recapping: bool,
    pub recap_key: String,
    pub recap_list: Vec<GoalRecap>,
    pub recap_pop: Option<Node>,
    pub recap_goal: String,
    pub recap_chip: Option<Node>,
    pub update_label: String,
    pub update_tip: String,
    pub limit_cols: Vec<Node>,
    pub limit_col_nodes: Vec<Node>,
    pub limit_drawn: HashMap<String, LimitGroup>,
    pub chip_w: f64,
    pub chip: Option<Node>,
    pub chip_key: ChipKey,
    pub limits_w: f64,
    pub spent_w: f64,
    pub compact_w: f64,
    pub idle: ModuleSlot,
    pub recap_seen: HashMap<String, bool>,
    pub sample: bool,
    pub top: Option<Node>,
    pub tour: ModuleSlot,
    pub news_checked: bool,
}

impl View {
    /// Creates a new `ViewRef` (`Rc<RefCell<View>>`) with its `Weak` self-reference wired up.
    pub fn new(s: Option<Session>, hub: Arc<Hub>, native: bool) -> ViewRef {
        let set = hub.settings();
        let v = Rc::new_cyclic(|me| {
            RefCell::new(View {
                me: me.clone(),
                pinned: None,
                hooks: ViewHooks::default(),
                s: s.clone(),
                hub,
                root: None,
                body: None,
                wall: None,
                empty: None,
                pr_open: None,
                pr_seen: HashMap::new(),
                area: None,
                field: None,
                wall_stack: None,
                wall_park: None,
                goals: None,
                ui_goals: None,
                goal_chips: HashMap::new(),
                goal_lines: Vec::new(),
                briefs: None,
                brief_key: String::new(),
                filter_slot: None,
                notes_slot: None,
                goals_slot: None,
                sections: Vec::new(),
                stats: HashMap::new(),
                console: None,
                d_dot: None,
                d_line: None,
                d_actions: None,
                cmd: None,
                d_msg: None,
                d_pick: None,
                d_text: String::new(),
                d_spans: Vec::new(),
                d_width: 0.0,
                d_msg_h: 0.0,
                bar_h: CONSOLE_H,
                cmd_tray: ModuleSlot::default(),
                tiles: ModuleMap::default(),
                order: Vec::new(),
                shown: Vec::new(),
                sel: None,
                native,
                header: None,
                stats_row: None,
                compact: None,
                spent_stat: None,
                goal: String::new(),
                done_filter: false,
                done_screen: None,
                done_list: None,
                arch_screen: None,
                arch_list: None,
                arch_left: HashMap::new(),
                arch_checked: HashMap::new(),
                arch_rows: HashMap::new(),
                arch_empty: None,
                arch_field: None,
                arch_query: String::new(),
                empty_arch: None,
                empty_arch_label: String::new(),
                focus: ModuleSlot::default(),
                shell: None,
                holder: None,
                rail_list: None,
                project: String::new(),
                host_only: String::new(),
                proj_names: Vec::new(),
                rail_filt: FilterSlot::default(),
                wall_filt: FilterSlot::default(),
                op_only: String::new(),
                op_key: String::new(),
                op_menus: false,
                bar_pick: ModuleSlot::default(),
                limits_box: None,
                update_box: None,
                update_btn: None,
                update_pick: None,
                head_mark: None,
                upd: UpdateRun::default(),
                rows: HashMap::new(),
                dialog: None,
                bar: ModuleSlot::default(),
                blurred: Vec::new(),
                bar_body_w: 0.0,
                bar_body_h: 0.0,
                settings: ModuleSlot::default(),
                ask_send: None,
                bar_key: String::new(),
                cols: 1,
                set,
                d_pend: String::new(),
                d_state0: None,
                last_pick: None,
                last_pick_x: 0.0,
                last_pick_y: 0.0,
                ui: None,
                ui_cur: None,
                ui_limits: BTreeMap::new(),
                ui_bar: None,
                ui_park: None,
                rule: None,
                ui_note: None,
                script_keys: Vec::new(),
                script_asked: String::new(),
                head_brand: None,
                head_right: None,
                empty_go: None,
                empty_agents: None,
                empty_body: None,
                empty_top: None,
                empty_icon: None,
                empty_wide: Vec::new(),
                empty_cards: Vec::new(),
                empty_icon_on: false,
                ui_head_on: false,
                ui_head: None,
                fullscreen: false,
                slim: false,
                terms: ModuleMap::default(),
                term_size: 0.0,
                term_look: String::new(),
                term_menu: false,
                win_title: String::new(),
                head_title: None,
                new_btn: None,
                clean_btn: None,
                clean_pick: None,
                toast_box: None,
                clean_icon: None,
                cleanable: false,
                clean_busy: false,
                look: ThemeLook::default(),
                look_set: Settings::default(),
                backdrop: None,
                overlay: None,
                recapping: false,
                recap_key: String::new(),
                recap_list: Vec::new(),
                recap_pop: None,
                recap_goal: String::new(),
                recap_chip: None,
                update_label: String::new(),
                update_tip: String::new(),
                limit_cols: Vec::new(),
                limit_col_nodes: Vec::new(),
                limit_drawn: HashMap::new(),
                chip_w: 0.0,
                chip: None,
                chip_key: ChipKey::default(),
                limits_w: 0.0,
                spent_w: 0.0,
                compact_w: 0.0,
                idle: ModuleSlot::default(),
                recap_seen: HashMap::new(),
                sample: false,
                top: None,
                tour: ModuleSlot::default(),
                news_checked: false,
            })
        });
        if let Some(sess) = s {
            let p = sess.pin(v.clone());
            v.borrow_mut().pinned = Some(p);
        }
        v.borrow_mut().install_default_hooks();
        v
    }

    /// Installs all default sibling module hooks (`wall`, `settings_view`, `focus`, `script_view`)
    /// and initializes the persistent per-view `TermStore`. Called automatically by `View::new`.
    pub fn install_default_hooks(&mut self) {
        self.terms.insert(0, crate::term_pane::TermStore::default());
        crate::wall::install_wall(self);
        crate::settings_view::install_settings_hooks(self);
        crate::focus::install_focus_hooks(self);
        crate::script_view::install_panel_hooks(self);
    }

    pub fn rc(&self) -> ViewRef {
        self.me.upgrade().expect("View alive")
    }

    pub fn weak(&self) -> Weak<RefCell<View>> {
        self.me.clone()
    }

    /// Returns a `Send + Sync + Clone` ticket to run closures against this `View` on the session
    /// thread (from worker threads or timers). `None` in detached unit tests without a `Session`.
    pub fn pinned(&self) -> Option<Pinned<ViewRef>> {
        self.pinned.clone()
    }

    /// Builds a `Node` event callback (`impl Fn() + 'static`) that upgrades `self.me` and invokes
    /// `f(&mut View)`.
    pub fn cb(&self, f: impl Fn(&mut View) + 'static) -> impl Fn() + 'static {
        let me = self.me.clone();
        move || {
            if let Some(v) = me.upgrade() {
                f(&mut v.borrow_mut());
            }
        }
    }

    /// Schedules `f` (which may capture `!Send` session-thread handles like `Node`)
    /// to run on the session thread after `d` (Go `v.later()`).
    /// Returns `None` when `self.s` is `None` (detached tests).
    pub fn later(&self) -> Option<LaterFn> {
        let sess = self.s.clone()?;
        Some(Rc::new(move |d: Duration, f: Box<dyn FnOnce() + 'static>| {
            let pinned = sess.pin(RefCell::new(Some(f)));
            std::thread::spawn(move || {
                if !d.is_zero() {
                    std::thread::sleep(d);
                }
                pinned.update(|cell| {
                    if let Some(f) = cell.borrow_mut().take() {
                        f();
                    }
                });
            });
        }))
    }

    /// Schedules a closure that mutates `View` on the session thread after `d`.
    pub fn after(&self, d: Duration, f: impl FnOnce(&mut View) + Send + 'static) {
        if let Some(pv) = self.pinned() {
            std::thread::spawn(move || {
                if !d.is_zero() {
                    std::thread::sleep(d);
                }
                pv.update(move |v| f(&mut v.borrow_mut()));
            });
        }
    }

    /// Runs `f` on the session thread after the current dispatch (Go `v.s.Update(fn)`).
    pub fn defer(&self, f: impl FnOnce(&mut View) + 'static) {
        if let Some(s) = &self.s {
            let me = self.me.clone();
            s.update(move || {
                if let Some(v) = me.upgrade() {
                    f(&mut v.borrow_mut());
                }
            });
        }
    }

    pub fn install_wall_hooks(&mut self, h: Rc<dyn WallHooks>) {
        self.hooks.wall = Some(h);
    }

    pub fn install_focus_hooks(&mut self, h: Rc<dyn FocusHooks>) {
        self.hooks.focus = Some(h);
    }

    pub fn install_settings_hooks(&mut self, h: Rc<dyn SettingsHooks>) {
        self.hooks.settings = Some(h);
    }

    pub fn install_panel_hooks(&mut self, h: Rc<dyn PanelHooks>) {
        self.hooks.panels = Some(h);
    }

    /// Port of Go `(v *View) closeDialog()`.
    pub fn close_dialog(&mut self) {
        self.ask_send = None;
        if let Some(h) = self.hooks.settings.clone() {
            h.settings_close(self);
        }
        if let Some(d) = self.dialog.take() {
            d.remove();
        }
        if let Some(h) = self.hooks.panels.clone() {
            h.unblur(self);
        }
        if let Some(h) = self.hooks.wall.clone() {
            h.sync_idle(self);
        }
    }

    /// Port of Go `(v *View) showDialog(d)`.
    pub fn show_dialog(&mut self, d: Node) {
        if self.dialog.is_some() {
            d.no_fade();
        }
        self.close_dialog();
        let cb = self.cb(View::close_dialog);
        let d = d.on_dismiss(cb);
        if let Some(body) = &self.body {
            body.add(d.clone());
        }
        self.dialog = Some(d);
        if let Some(h) = self.hooks.wall.clone() {
            h.sync_idle(self);
        }
    }

    /// Port of Go `(v *View) play(src)`.
    pub fn play(&self, src: &str) {
        if self.set.sounds {
            if let Some(s) = &self.s {
                s.play(src);
            }
        }
    }

    /// Port of Go `(v *View) titleInset()`.
    pub fn title_inset(&self) -> f64 {
        if self.native && !self.fullscreen {
            72.0
        } else {
            0.0
        }
    }

    /// Port of Go `(v *View) headerH(compact)`.
    pub fn header_h(&self, compact: bool) -> f64 {
        if self.native {
            66.0
        } else if compact {
            44.0
        } else {
            60.0
        }
    }

    /// Port of Go `(v *View) stat(key, label)` (view.go).
    pub fn stat(&mut self, key: &str, text: &str) -> Node {
        let n = label("0").font_size(22.0).weight(650);
        self.stats.insert(key.to_string(), n.clone());
        let me = self.weak();
        let key_s = key.to_string();
        panel().w(STAT_W).h(46.0).kids([
            vstack()
                .gap(0.0)
                .anchor(A {
                    left: px(0.0),
                    center_y: px(0.0),
                    ..A::default()
                })
                .kids([n, label(text).font_size(11.0).color("$inkFaint")]),
            glass().anchor(fill()).on_pick(move |_, _, _| {
                if let Some(v) = me.upgrade() {
                    let mut v = v.borrow_mut();
                    if let Some(h) = v.hooks.focus.clone() {
                        h.close_focus(&mut v);
                    }
                    for sec in &v.sections {
                        if sec.key == key_s && sec.node.parent().is_some() {
                            sec.node.reveal();
                        }
                    }
                    if key_s == "need" {
                        if let Some(h) = v.hooks.wall.clone() {
                            h.next_waiting(&mut v);
                        }
                    }
                }
            }),
        ])
    }

    /// Port of Go `(v *View) unlessTour(fn)` (view.go).
    pub fn unless_tour(&self, f: impl Fn(&mut View) + 'static) -> impl Fn() + 'static {
        let me = self.weak();
        move || {
            if let Some(v) = me.upgrade() {
                let mut v = v.borrow_mut();
                if v.tour.is_none() {
                    f(&mut v);
                }
            }
        }
    }

    /// Port of Go `(v *View) menus()` (view.go).
    pub fn menus(&self) -> Vec<Menu> {
        if let Some(m) = self.hooks.focus.as_ref().and_then(|h| h.term_menus(self)) {
            return m;
        }
        let mod_k = sb_platform::MOD_KEY;
        vec![
            Menu::new(
                "Switchboard",
                [
                    MenuItem::new(
                        "Check for Updates…",
                        self.unless_tour(View::check_for_updates),
                    ),
                    MenuItem::new(
                        "Settings…",
                        self.unless_tour(|v| {
                            if let Some(h) = v.hooks.settings.clone() {
                                h.open_settings(v);
                            }
                        }),
                    )
                    .key(format!("{mod_k}+,")),
                ],
            )
            .app(),
            Menu::new(
                "File",
                [MenuItem::new(
                    "New Session…",
                    self.unless_tour(|v| {
                        if let Some(h) = v.hooks.wall.clone() {
                            h.open_new(v);
                        }
                    }),
                )
                .key(format!("{mod_k}+n"))],
            ),
            Menu::new(
                "Session",
                [
                    MenuItem::new("Write a Message", self.unless_tour(View::focus_input))
                        .key(format!("{mod_k}+l")),
                    MenuItem::new(
                        "Next Session That Needs You",
                        self.unless_tour(|v| {
                            if let Some(h) = v.hooks.wall.clone() {
                                h.next_waiting(v);
                            }
                        }),
                    )
                    .key(format!("{mod_k}+j")),
                    MenuItem::new(
                        "Interrupt the Turn",
                        self.unless_tour(View::interrupt_target),
                    )
                    .key(format!("{mod_k}+.")),
                ],
            ),
            Menu::new(
                "View",
                [
                    MenuItem::new(
                        "Commands…",
                        self.unless_tour(|v| {
                            if let Some(h) = v.hooks.settings.clone() {
                                h.open_palette(v);
                            }
                        }),
                    )
                    .key(format!("{mod_k}+k")),
                    MenuItem::new(
                        "All Sessions",
                        self.unless_tour(|v| {
                            if let Some(h) = v.hooks.focus.clone() {
                                h.close_focus(v);
                            }
                        }),
                    )
                    .key(format!("{mod_k}+0")),
                ],
            ),
            Menu::new(
                "Help",
                [
                    MenuItem::new(
                        "Keyboard Shortcuts",
                        self.unless_tour(|v| {
                            if let Some(h) = v.hooks.settings.clone() {
                                h.open_shortcuts(v);
                            }
                        }),
                    ),
                    MenuItem::new(
                        "Report a Problem…",
                        self.unless_tour(|v| {
                            if let Some(h) = v.hooks.settings.clone() {
                                h.report_problem(v);
                            }
                        }),
                    ),
                ],
            ),
        ]
    }

    /// Port of Go `(v *View) interruptTarget()`.
    pub fn interrupt_target(&mut self) {
        let target = self
            .hooks
            .focus
            .as_ref()
            .and_then(|h| h.focus_agent(self))
            .or_else(|| self.sel.clone())
            .unwrap_or_else(|| self.hub.dispatcher.clone());
        target.drv().interrupt(&target);
    }

    /// Port of Go `(v *View) build()` (view.go).
    pub fn build(&mut self) -> Node {
        self.win_title = "Switchboard".to_string();
        if !self.sample {
            if let Some(s) = self.s.clone() {
                s.set_title(&self.win_title);
                s.set_theme(theme_tokens_for(&self.set, &self.set.theme));
                s.set_metrics(metrics_compact());
                s.preload_sounds([sound_need()]);
                s.add_font("Inter", [inter_uri()]);
                s.add_font("JetBrains Mono", [mono_uri()]);
                s.add_font("Lucide", [icon_uri()]);
                s.set_fonts("Inter", "JetBrains Mono", std::iter::empty::<&str>());
                s.set_menu(self.menus());
            }
            if let Some(h) = self.hooks.focus.clone() {
                h.bind_keys(self);
            }
            if let Some(h) = self.hooks.panels.clone() {
                h.bind_script_keys(self);
            }
        }

        self.stats.clear();
        self.op_menus = !self.set.operators.is_empty();
        self.limits_box = Some(hstack().gap(sb_core::usage::LIMITS_GAP).align(Align::Center));
        self.update_box = Some(hstack().align(Align::Center));
        self.build_update_button();
        self.draw_update();
        if let Some(h) = self.hooks.wall.clone() {
            h.draw_limits(self);
        }
        self.compact = Some(rich_text(Vec::<Span>::new()).font_size(12.0).color("$inkDim"));
        let spent = self.stat("spent", "Spent");
        self.spent_stat = Some(spent.clone());
        let s_need = self.stat("need", state_word("need"));
        let s_work = self.stat("work", state_word("work"));
        let s_done = self.stat("done", state_word("done"));
        self.stats_row = Some(
            hstack()
                .gap(STAT_GAP)
                .align(Align::Center)
                .kids([s_need, s_work, s_done, spent]),
        );
        let head_title = label(APP_NAME).font_size(15.0).weight(650);
        let head_mark = brand_mark();
        let head_brand = hstack()
            .gap(BRAND_GAP)
            .align(Align::Center)
            .kids([head_mark.clone(), head_title.clone()]);
        self.head_title = Some(head_title);
        self.head_mark = Some(head_mark);
        self.head_brand = Some(head_brand.clone());
        let new_btn = new_session_button(self.cb(|v| {
            if let Some(h) = v.hooks.wall.clone() {
                h.open_new(v);
            }
        }));
        self.new_btn = Some(new_btn);
        if let Some(h) = self.hooks.wall.clone() {
            h.build_clean(self);
        }
        let head_right = hstack().gap(RIGHT_GAP).align(Align::Center).anchor(A {
            right: px(HEADER_PAD_R),
            center_y: px(0.0),
            ..A::default()
        });
        self.head_right = Some(head_right.clone());
        if !self.sample {
            if let Some(s) = self.s.clone() {
                let me = self.weak();
                s.on_fullscreen(move |on| {
                    if let Some(v) = me.upgrade() {
                        v.borrow_mut().set_fullscreen(on);
                    }
                });
            }
        }
        let ui_park = panel();
        self.ui_park = Some(ui_park.clone());
        let header = panel()
            .dock(Dock::Top)
            .h(self.header_h(false))
            .bg("$titlebar")
            .window_drag()
            .kids([park(ui_park), head_brand, head_right]);
        self.header = Some(header.clone());
        self.fit_header();
        let rule = panel().dock(Dock::Top).h(1.0).bg("$edgeSoft");
        let ui_bar = panel().dock(Dock::Top).h(0.0).bg("$bg");
        self.rule = Some(rule.clone());
        self.ui_bar = Some(ui_bar.clone());
        self.load_ui();
        if let Some(h) = self.hooks.panels.clone() {
            h.draw_bar(self);
        }

        if let Some(s) = &self.s {
            let (w, h) = s.viewport();
            self.cols = cols_for(w, h);
        } else {
            self.cols = 1;
        }
        let wall_inner = if let Some(h) = self.hooks.wall.clone() {
            h.build_wall(self)
        } else {
            let wp = panel().h(WALL_PARK_H);
            let ws = vstack().gap(0.0).align(Align::Stretch);
            self.wall_park = Some(wp);
            self.wall_stack = Some(ws.clone());
            ws
        };
        let wall_park = self
            .wall_park
            .clone()
            .unwrap_or_else(|| panel().h(WALL_PARK_H));
        let wall = scroll()
            .anchor(fill())
            .kids([wall_inner, park(wall_park)]);
        self.wall = Some(wall.clone());
        let empty_go = if let Some(h) = self.hooks.wall.clone() {
            h.build_empty(self)
        } else {
            vstack().kids([label("No sessions yet")])
        };
        self.empty_go = Some(empty_go.clone());
        self.empty = Some(empty_go);

        let me_floor = self.weak();
        let floor = glass().anchor(fill()).on_pick(move |x, y, _| {
            if let Some(v) = me_floor.upgrade() {
                let mut v = v.borrow_mut();
                let now = Instant::now();
                let near = (x - v.last_pick_x).abs() < 8.0 && (y - v.last_pick_y).abs() < 8.0;
                if near
                    && v.last_pick
                        .is_some_and(|lp| now.duration_since(lp) < Duration::from_millis(450))
                {
                    v.last_pick = None;
                    if let Some(h) = v.hooks.wall.clone() {
                        h.open_new(&mut v);
                    }
                    return;
                }
                v.last_pick = Some(now);
                v.last_pick_x = x;
                v.last_pick_y = y;
            }
        });
        let field = panel().kids([floor, wall]);
        self.field = Some(field.clone());

        let console = self.build_console();
        self.console = Some(console.clone());
        let tray_node = self
            .hooks
            .focus
            .clone()
            .and_then(|h| h.init_cmd_tray(self))
            .unwrap_or_else(|| panel().dock(Dock::Bottom).h(0.0));
        self.restore_bar_draft();
        let pick_panel = self
            .hooks
            .focus
            .clone()
            .and_then(|h| h.init_bar_picker(self))
            .unwrap_or_else(|| panel().dock(Dock::Bottom).h(0.0));
        let d_msg = self.d_msg.clone().unwrap_or_else(panel);
        let area = dock_panel()
            .anchor(fill())
            .kids([console, pick_panel, tray_node, d_msg, field]);
        self.area = Some(area.clone());

        if !self.sample {
            if let Some(s) = self.s.clone() {
                let me = self.weak();
                s.on_file_drop(move |files, x, y| {
                    if let Some(v) = me.upgrade() {
                        let mut v = v.borrow_mut();
                        if let Some(h) = v.hooks.focus.clone() {
                            h.drop_files(&mut v, files, x, y);
                        }
                    }
                });
            }
        }
        let backdrop = panel().anchor(fill());
        let overlay = panel().anchor(fill());
        let body = panel().bg("$bg").kids([backdrop.clone(), area]);
        self.backdrop = Some(backdrop);
        self.overlay = Some(overlay.clone());
        self.body = Some(body.clone());
        let set = self.set.clone();
        self.apply_look(set);

        let agents = self.hub.agents();
        for a in &agents {
            self.add_tile(a);
        }
        if let Some(h) = self.hooks.wall.clone() {
            h.layout_wall(self);
        }
        self.sync_empty();
        self.refresh_summary();
        let disp_snap = self.hub.dispatcher.snapshot();
        self.update_dispatcher(&disp_snap);

        if !self.sample {
            if let Some(s) = self.s.clone() {
                let me = self.weak();
                s.on_resize(move |w, h| {
                    if let Some(v) = me.upgrade() {
                        let mut v = v.borrow_mut();
                        v.resized(w, h);
                        if v.tour.is_some() {
                            v.tour_resized(w, h);
                        }
                    }
                });
            }
        }

        let root = dock_panel()
            .anchor(fill())
            .kids([header, ui_bar, rule, body]);
        self.root = Some(root.clone());
        self.refresh_ui();
        if let Some(s) = self.s.clone() {
            let me = self.weak();
            s.on_focus(move |on| {
                if let Some(v) = me.upgrade() {
                    let mut v = v.borrow_mut();
                    if v.focus.is_none() {
                        return;
                    }
                    if let Some(h) = v.hooks.focus.clone() {
                        if on {
                            h.focus_arrive(&mut v);
                        } else {
                            h.focus_depart(&mut v);
                        }
                    }
                }
            });
        }
        if !self.sample {
            if let Some(h) = self.hooks.wall.clone() {
                h.watch_idle(self);
            }
            if let Some(l) = hub_take_link(&self.hub) {
                if let Some(h) = self.hooks.settings.clone() {
                    h.show_link(self, l);
                }
            }
        }
        let toast_box = vstack().gap(TOAST_GAP).align(Align::End);
        self.toast_box = Some(toast_box.clone());
        let top = panel().kids([root, overlay, toast_box]);
        self.top = Some(top.clone());
        top
    }

    /// Port of Go `(v *View) resized(w, h)` (view.go).
    pub fn resized(&mut self, w: f64, h: f64) {
        self.fit_header();
        if let Some(hk) = self.hooks.wall.clone() {
            hk.fit_empty(self);
            if hk.bar_open(self) {
                hk.bar_refit(self);
            }
        }
        if let Some(hk) = self.hooks.settings.clone() {
            hk.settings_fit(self);
        }
        self.fit_console(w, h);
        if self.goals.as_ref().is_some_and(|g| !g.children().is_empty()) {
            if let Some(hk) = self.hooks.wall.clone() {
                hk.layout_goals(self);
            }
        }
        let c = cols_for(w, h);
        if c != self.cols {
            self.cols = c;
            for sec in &self.sections {
                if sec.inbox {
                    continue;
                }
                let cols = if sec.key == "done" || sec.key == "ended" {
                    grid_cols(c + 1)
                } else {
                    grid_cols(c)
                };
                sec.body.set_prop("columns", grid(cols).prop("columns"));
            }
        }
    }

    /// Port of Go `(v *View) setFullscreen(on)` (view.go).
    pub fn set_fullscreen(&mut self, on: bool) {
        self.fullscreen = on;
        self.fit_header();
    }

    /// Port of Go `(v *View) buildConsole()` (view.go).
    pub fn build_console(&mut self) -> Node {
        let d = self.hub.dispatcher.clone();
        let d_dot = panel().w(8.0).h(8.0).radius(4.0).anchor(A {
            left: px(20.0),
            top: px(D_MSG_PAD + (D_MSG_LINE - 8.0) / 2.0),
            ..A::default()
        });
        let me_link = self.weak();
        let d_line = link_text(Vec::new(), move |raw| {
            if let Some(v) = me_link.upgrade() {
                v.borrow().open_link(raw);
            }
        })
        .click_through()
        .font_size(12.0)
        .color("$inkDim")
        .anchor(A {
            left: px(D_MSG_LEFT),
            right: px(16.0),
            top: px(D_MSG_PAD),
            ..A::default()
        });
        let me_pick = self.weak();
        let d_open = d.clone();
        let d_pick = glass()
            .hover_fill("$hover")
            .anchor(fill())
            .tip("Open the dispatcher conversation")
            .on_pick(move |_, _, _| {
                if let Some(v) = me_pick.upgrade() {
                    let mut v = v.borrow_mut();
                    if let Some(h) = v.hooks.focus.clone() {
                        h.open_focus(&mut v, &d_open);
                    }
                }
            });
        let d_msg = panel()
            .dock(Dock::Bottom)
            .h(0.0)
            .bg("$titlebar")
            .clips()
            .kids([
                panel().h(1.0).bg("$edgeSoft").anchor(A {
                    left: px(0.0),
                    right: px(0.0),
                    top: px(0.0),
                    ..A::default()
                }),
                d_dot.clone(),
                d_pick.clone(),
                d_line.clone(),
            ]);
        let d_actions = hstack().gap(6.0).align(Align::Center);
        self.d_dot = Some(d_dot);
        self.d_line = Some(d_line);
        self.d_pick = Some(d_pick);
        self.d_msg = Some(d_msg);
        self.d_actions = Some(d_actions.clone());
        if let Some(s) = &self.s {
            let (w, h) = s.viewport();
            self.fit_console(w, h);
        }
        let cmd = textarea("")
            .rows(2)
            .max_rows(4)
            .enter_sends()
            .placeholder(
                "Ask the dispatcher to start, steer or report on sessions, or to run a goal as a swarm",
            );
        self.bar_h = CONSOLE_H;
        let me_h = self.weak();
        cmd.on_height(move |h| {
            if let Some(v) = me_h.upgrade() {
                let mut v = v.borrow_mut();
                v.bar_h = h + BAR_PAD;
                if let Some(c) = &v.console {
                    c.h(v.bar_h);
                }
            }
        });
        let me_in = self.weak();
        cmd.on_input(move |s| {
            if let Some(v) = me_in.upgrade() {
                let mut v = v.borrow_mut();
                if let Some(h) = v.hooks.focus.clone() {
                    h.bar_pick_input(&mut v, s);
                }
                v.keep_bar_draft();
            }
        });
        let me_sub = self.weak();
        cmd.on_submit(move |s| {
            if let Some(v) = me_sub.upgrade() {
                v.borrow_mut().submit_bar(s);
            }
        });
        let me_paste = self.weak();
        let d_paste = d.clone();
        cmd.on_large_paste(move |s| {
            if let Some(v) = me_paste.upgrade() {
                let mut v = v.borrow_mut();
                if let Some(h) = v.hooks.focus.clone() {
                    return h.large_paste(&mut v, &d_paste, s);
                }
            }
            String::new()
        });
        self.cmd = Some(cmd.clone());
        let cmd_btn = cmd.clone();
        let me_btn = self.weak();
        panel()
            .dock(Dock::Bottom)
            .h(self.bar_h)
            .bg("$titlebar")
            .clips()
            .kids([
                panel().h(1.0).bg("$edgeSoft").anchor(A {
                    left: px(0.0),
                    right: px(0.0),
                    top: px(0.0),
                    ..A::default()
                }),
                hstack()
                    .gap(10.0)
                    .align(Align::Center)
                    .anchor(A {
                        left: px(16.0),
                        right: px(16.0),
                        center_y: px(0.0),
                        ..A::default()
                    })
                    .kids([
                        icon(IC_SPARKLES, 16.0, "$accent"),
                        cmd.fill(1.0),
                        kbd(&format!("{MOD_LABEL}L")),
                        d_actions,
                        button("Send").primary().on_click(move || {
                            if let Some(v) = me_btn.upgrade() {
                                v.borrow_mut().submit_bar(&value_of(&cmd_btn));
                            }
                            cmd_btn.focus();
                        }),
                    ]),
            ])
    }

    /// Port of Go `(v *View) submitBar(text)` (view.go).
    pub fn submit_bar(&mut self, text: &str) {
        let imgs_empty = self
            .hooks
            .focus
            .as_ref()
            .map(|h| h.cmd_tray_imgs(self).is_empty())
            .unwrap_or(true);
        if text.trim().is_empty() && imgs_empty {
            return;
        }
        if text.trim() == "/cleanup" {
            if let Some(c) = &self.cmd {
                c.clear_value();
            }
            self.keep_bar_draft();
            if let Some(h) = self.hooks.wall.clone() {
                h.clean_up(self);
            }
            return;
        }
        if let Some(h) = self.hooks.panels.clone() {
            if h.run_script_verb(self, text) {
                if let Some(c) = &self.cmd {
                    c.clear_value();
                }
                self.keep_bar_draft();
                return;
            }
        }
        if let Some(h) = self.hooks.focus.clone() {
            if h.bar_pick_open(self, text) && h.bar_pick_tab(self, false, text, -1) {
                return;
            }
        }
        if let Some(c) = &self.cmd {
            c.clear_value();
        }
        if let Some(h) = self.hooks.focus.clone() {
            h.bar_pick_clear(self);
        }
        let imgs = self
            .hooks
            .focus
            .clone()
            .map(|h| h.cmd_tray_take(self))
            .unwrap_or_default();
        self.keep_bar_draft();
        let routed = self
            .hooks
            .wall
            .as_ref()
            .map(|h| h.route_operator(self, text))
            .unwrap_or_else(|| text.to_string());
        let d = self.hub.dispatcher.clone();
        std::thread::spawn(move || {
            d.deliver(&routed, "user", imgs);
        });
    }

    /// Port of Go `(v *View) keepBarDraft()` (view.go).
    pub fn keep_bar_draft(&self) {
        let text = self.cmd.as_ref().map(value_of).unwrap_or_default();
        let images = self
            .hooks
            .focus
            .as_ref()
            .map(|h| h.cmd_tray_imgs(self))
            .unwrap_or_default();
        hub_set_bar_draft(&self.hub, Draft { text, images });
    }

    /// Port of Go `(v *View) restoreBarDraft()` (view.go).
    pub fn restore_bar_draft(&mut self) {
        let d = hub_bar_draft(&self.hub);
        if let Some(cmd) = &self.cmd {
            cmd.set_value(&d.text);
        }
        if let Some(h) = self.hooks.focus.clone() {
            h.cmd_tray_restore(self, d.images);
        }
    }

    /// Port of Go `(v *View) fitConsole(w, h)` (view.go).
    pub fn fit_console(&mut self, w: f64, _h: f64) {
        self.d_width = w - D_MSG_LEFT - 16.0;
        self.draw_dispatcher_line();
    }

    /// Port of Go `(v *View) drawDispatcherLine()` (view.go).
    pub fn draw_dispatcher_line(&mut self) {
        let lines = dispatcher_lines(&self.d_text, self.d_width);
        self.d_msg_h = 2.0 * D_MSG_PAD + lines.len() as f64 * D_MSG_LINE;
        if let Some(dl) = &self.d_line {
            dl.set_spans(reflow_spans(&self.d_spans, &lines.join("\n")));
        }
        if let Some(dm) = &self.d_msg {
            dm.h(self.d_msg_h);
        }
    }

    /// Port of Go `(v *View) focusInput()` (view.go).
    pub fn focus_input(&mut self) {
        if self.focus.is_none() {
            self.focus_command();
            return;
        }
        self.close_dialog();
        if let Some(h) = self.hooks.focus.clone() {
            h.focus_drop_subs(self);
            if let Some(comp) = h.focus_composer(self) {
                comp.focus();
            }
        }
    }

    /// Port of Go `(v *View) focusCommand()` (view.go).
    pub fn focus_command(&mut self) {
        let disp_focused = self
            .hooks
            .focus
            .as_ref()
            .and_then(|h| h.focus_agent(self))
            .is_some_and(|a| Arc::ptr_eq(&a, &self.hub.dispatcher));
        if disp_focused {
            self.close_dialog();
            if let Some(h) = self.hooks.focus.clone() {
                h.focus_drop_subs(self);
                if let Some(comp) = h.focus_composer(self) {
                    comp.focus();
                }
            }
            return;
        }
        if let Some(h) = self.hooks.focus.clone() {
            h.close_focus(self);
        }
        self.close_dialog();
        if let Some(cmd) = &self.cmd {
            cmd.focus();
        }
    }

    /// Port of Go `(v *View) updateDispatcher(s Snapshot)` (view.go).
    pub fn update_dispatcher(&mut self, s: &Snapshot) {
        let tok = format!("${}", state_token(s.state));
        if let Some(dot) = &self.d_dot {
            dot.bg(tok);
        }
        let mut line = "Dispatcher is idle".to_string();
        let mut color = "$inkFaint";
        let mut reply: Option<Vec<Span>> = None;
        for e in s.entries.iter().rev() {
            match e.kind {
                EntryKind::Assistant => {
                    let sp = markdown_spans(&e.text);
                    line = span_text(&sp);
                    color = "$inkDim";
                    reply = Some(sp);
                    break;
                }
                EntryKind::Widget => {
                    let kind = e
                        .widget
                        .as_ref()
                        .and_then(|w| w.get("kind").and_then(|v| v.as_str()))
                        .unwrap_or("");
                    let title = e
                        .widget
                        .as_ref()
                        .and_then(|w| w.get("title").and_then(|v| v.as_str()))
                        .unwrap_or("");
                    line = format!("Dispatcher shows a {kind}");
                    if !title.is_empty() {
                        line.push_str(": ");
                        line.push_str(title);
                    }
                    color = "$inkDim";
                    break;
                }
                EntryKind::User => break,
                _ => {}
            }
        }
        if s.state == State::Working || s.state == State::Starting {
            line = format!(
                "Dispatcher: {}",
                s.activity.trim_start_matches("mcp__switchboard__")
            );
            color = "$inkDim";
        } else if let Some(w) = hub_dispatcher_warning(&self.hub) {
            line = w;
            color = "$stNeed";
        }
        if let Some(p) = s.pending.first() {
            line = format!("Dispatcher wants {} {}", p.tool, p.summary)
                .trim()
                .to_string();
            color = "$stNeed";
        }
        let mut reply_spans = match reply {
            Some(sp) if span_text(&sp) == line => sp,
            _ => plain_spans(&line),
        };
        if !s.queued.is_empty() {
            let mut prefix = plain_spans(&format!("{} pending  ·  ", s.queued.len()));
            prefix.extend(reply_spans);
            reply_spans = prefix;
        }
        self.d_spans = collapse_spans(&reply_spans);
        self.d_text = span_text(&self.d_spans);
        if let Some(dl) = &self.d_line {
            dl.set_color(color);
        }
        self.draw_dispatcher_line();

        let key = s
            .pending
            .first()
            .map(|p| p.req_id.clone())
            .unwrap_or_default();
        if key != self.d_pend || self.d_state0 != Some(s.state) {
            self.d_pend = key.clone();
            self.d_state0 = Some(s.state);
            if let Some(actions) = self.d_actions.clone() {
                actions.clear();
                let d = self.hub.dispatcher.clone();
                if !key.is_empty() {
                    let p = s.pending[0].clone();
                    let code = p
                        .input
                        .get("script")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    let is_script = code.is_some() && p.tool == "save_script";
                    if let Some(code_str) = code.clone().filter(|_| is_script) {
                        let me = self.weak();
                        let d2 = d.clone();
                        let p2 = p.clone();
                        let c2 = code_str.clone();
                        actions.add(button("Show script").on_click(move || {
                            if let Some(v) = me.upgrade() {
                                let mut v = v.borrow_mut();
                                if let Some(h) = v.hooks.panels.clone() {
                                    h.show_script_ask(&mut v, &d2, &p2, &c2);
                                }
                            }
                        }));
                    }
                    let d_deny = d.clone();
                    let req_deny = p.req_id.clone();
                    actions.add(button("Deny").on_click(move || {
                        answer_agent(&d_deny, &req_deny, false, false, &BTreeMap::new());
                    }));
                    let d_allow = d.clone();
                    let req_allow = p.req_id.clone();
                    actions.add(button("Allow").primary().on_click(move || {
                        answer_agent(&d_allow, &req_allow, true, false, &BTreeMap::new());
                    }));
                    if is_script && self.script_asked != p.req_id {
                        self.script_asked = p.req_id.clone();
                        if let Some(code_str) = code {
                            if let Some(h) = self.hooks.panels.clone() {
                                h.show_script_ask(self, &d, &p, &code_str);
                            }
                        }
                    }
                }
                if s.state == State::Working || s.state == State::Starting {
                    let d_int = d.clone();
                    actions.add(
                        button("Interrupt")
                            .tip("Interrupt the dispatcher")
                            .on_click(move || d_int.drv().interrupt(&d_int)),
                    );
                }
            }
        }
    }

    /// Port of Go `(v *View) syncEmpty()` (view.go).
    pub fn sync_empty(&mut self) {
        let (Some(wall), Some(empty), Some(field)) =
            (self.wall.clone(), self.empty.clone(), self.field.clone())
        else {
            return;
        };
        if self.order.is_empty() && empty.parent().is_none() {
            wall.remove();
            field.insert(1, empty);
            if let Some(later) = self.later() {
                let me = self.weak();
                later(
                    Duration::ZERO,
                    Box::new(move || {
                        if let Some(v) = me.upgrade() {
                            let mut v = v.borrow_mut();
                            if let Some(h) = v.hooks.wall.clone() {
                                h.fit_empty(&mut v);
                            }
                        }
                    }),
                );
            }
        } else if !self.order.is_empty() && empty.parent().is_some() {
            empty.remove();
            field.insert(1, wall);
        }
    }

    /// Port of Go `(v *View) addTile(a)` (view.go).
    pub fn add_tile(&mut self, a: &Arc<Agent>) {
        if !self.order.iter().any(|x| Arc::ptr_eq(x, a)) {
            self.order.push(a.clone());
        }
        if let Some(h) = self.hooks.wall.clone() {
            h.add_tile(self, a);
        }
    }

    /// Port of Go `(v *View) removeTile(a)` (view.go).
    pub fn remove_tile(&mut self, a: &Arc<Agent>) -> bool {
        let had = self.tiles.remove(&a.uid) || self.order.iter().any(|x| Arc::ptr_eq(x, a));
        if !had {
            return false;
        }
        let mut next: Option<Arc<Agent>> = None;
        if self
            .hooks
            .focus
            .as_ref()
            .and_then(|h| h.focus_agent(self))
            .is_some_and(|fa| Arc::ptr_eq(&fa, a))
        {
            let (list, _) = self.rail_order();
            next = Some(after_removal(&self.hub.dispatcher, &list, a));
        }
        self.order.retain(|x| !Arc::ptr_eq(x, a));
        if self.sel.as_ref().is_some_and(|x| Arc::ptr_eq(x, a)) {
            self.sel = None;
        }
        if let Some(h) = self.hooks.wall.clone() {
            h.layout_wall(self);
        }
        if let Some(n) = next {
            self.switch_to(&n);
        }
        true
    }

    /// Port of Go `(v *View) applyTheme(set)` (view.go).
    pub fn apply_theme(&mut self, set: &Settings) {
        if let Some(s) = &self.s {
            s.set_theme(theme_tokens_for(set, &set.theme));
        }
        self.apply_look(set.clone());
        if let Some(h) = self.hooks.wall.clone() {
            h.tile_restyle_all(self, set);
        }
        for r in self.rows.values_mut() {
            r.line_fx.retint(set);
            r.icon.retint(set);
        }
        if let Some(ic) = &self.clean_icon {
            ic.retint(set);
        }
        if let Some(h) = self.hooks.focus.clone() {
            h.focus_restyle(self, set);
        }
        if let Some(h) = self.hooks.wall.clone() {
            h.retint_idle(self);
        }
    }

    /// Port of Go `(v *View) refreshSummary()` (view.go).
    pub fn refresh_summary(&mut self) {
        let count = self.show_totals();
        if let Some(h) = self.hooks.wall.clone() {
            h.check_cleanup(self);
            h.check_recaps(self);
        }
        if !self.sample {
            self.win_title = window_title(*count.get("need").unwrap_or(&0));
            if let Some(s) = &self.s {
                s.set_title(&self.win_title);
            }
            self.sync_menu_bar();
        }
        if let Some(h) = self.hooks.wall.clone() {
            h.sync_projects(self);
            h.sync_operators(self);
        }
        self.fit_header();
    }

    /// Port of Go `(v *View) showTotals()` (view.go).
    pub fn show_totals(&mut self) -> HashMap<String, usize> {
        let mut count: HashMap<String, usize> = HashMap::new();
        let mut cost = Spend::default();
        for a in &self.order {
            let snap = self
                .hooks
                .wall
                .as_ref()
                .and_then(|h| h.tile_snap(self, a))
                .unwrap_or_else(|| a.snapshot());
            let state = self
                .hooks
                .wall
                .as_ref()
                .and_then(|h| h.tile_state(self, a))
                .unwrap_or(snap.state);
            *count.entry(group_of(state).to_string()).or_insert(0) += 1;
            cost.add(&snap);
        }
        for k in ["need", "work", "done"] {
            let n = *count.get(k).unwrap_or(&0);
            let c = if n == 0 {
                "$inkFaint"
            } else if k == "need" {
                "$stNeed"
            } else {
                "$ink"
            };
            if let Some(stat) = self.stats.get(k) {
                stat.set_text(n.to_string()).set_color(c);
            }
        }
        let spent = cost.format_spend();
        self.spent_w = drawn_w(
            &spent,
            22.0,
            FontOpts {
                weight: 650,
                ..Default::default()
            },
        )
        .ceil();
        if let Some(stat) = self.stats.get("spent") {
            stat.set_text(&spent)
                .set_color(if cost.known > 0.0 { "$ink" } else { "$inkFaint" });
        }
        if let Some(ss) = &self.spent_stat {
            ss.w(STAT_W.max(self.spent_w));
            if let Some(sr) = &self.stats_row {
                set_kid(sr, ss, !cost.unknown());
            }
        }
        let mut spans = compact_counts(&count);
        if !cost.unknown() {
            if !spans.is_empty() {
                spans.push(Span::new(COUNT_GAP));
            }
            spans.push(Span::new(&spent).color("$inkFaint"));
        }
        self.compact_w = spans
            .iter()
            .map(|sp| spaced_text_w(&sp.text, 12.0))
            .sum();
        if let Some(c) = &self.compact {
            c.set_spans(spans);
        }
        count
    }

    /// Port of Go `(v *View) tick()` (view.go).
    pub fn tick(&mut self) {
        if let Some(h) = self.hooks.settings.clone() {
            h.check_news(self);
        }
        if let Some(h) = self.hooks.wall.clone() {
            h.tile_tick_all(self);
        }
        if let Some(h) = self.hooks.focus.clone() {
            h.focus_tick_clock(self);
        }
        let should_ui = self.ui.as_ref().is_some_and(|u| u.tick) || self.limits_moved();
        if self.ui.is_some() && should_ui {
            self.refresh_ui();
        }
    }

    /// Port of Go `(v *View) openRename(a)` (view.go).
    pub fn open_rename(&mut self, a: &Arc<Agent>) {
        let field = text_field(a.snapshot().meta.title);
        let save_hub = self.hub.clone();
        let save_a = a.clone();
        let save_me = self.weak();
        let save = Rc::new(move |s: &str| {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                hub_rename(&save_hub, &save_a, trimmed);
            }
            if let Some(v) = save_me.upgrade() {
                v.borrow_mut().close_dialog();
            }
        });
        let save_sub = save.clone();
        field.on_submit(move |s| save_sub(s));
        field.on_input(|_| {});
        let field_btn = field.clone();
        let save_btn = save.clone();
        let d = dialog("Rename session").card_size(420.0, 150.0).kids([
            field.clone().anchor(A {
                left: px(20.0),
                right: px(20.0),
                top: px(16.0),
                ..A::default()
            }),
            hstack()
                .gap(8.0)
                .anchor(A {
                    right: px(20.0),
                    bottom: px(20.0),
                    ..A::default()
                })
                .kids([
                    button("Cancel").on_click(self.cb(View::close_dialog)),
                    button("Rename").primary().on_click(move || {
                        save_btn(&value_of(&field_btn));
                    }),
                ]),
        ]);
        self.show_dialog(d);
        field.focus();
    }

    // ------------------------------------------------------------ Update UI (view.go)

    /// Port of Go `(v *View) drawUpdate()` (view.go).
    pub fn draw_update(&mut self) {
        if let Some(ub) = &self.update_box {
            ub.clear();
        }
        self.update_label.clear();
        self.update_tip.clear();
        let tag = hub_update_ready(&self.hub);
        if self.hub.restarting.load(Ordering::SeqCst) {
            self.update_label = "Restarting…".to_string();
            if let Some(ub) = &self.update_box {
                ub.add(button(&self.update_label).set_disabled(true));
            }
        } else if !tag.is_empty() && self.hub.idle_restart.load(Ordering::SeqCst) {
            self.update_label = "Restarts when idle".to_string();
            let tip = format!(
                "Restarts into {} once every session is idle",
                tag.trim_start_matches('v')
            );
            let cb = self.cb(View::restart_to_update);
            if let Some(ub) = &self.update_box {
                ub.add(button(&self.update_label).tip(tip).on_click(cb));
            }
        } else if !tag.is_empty() {
            self.update_tip = format!("Update {} is ready", tag.trim_start_matches('v'));
            if let Some(up) = &self.update_pick {
                up.tip(&self.update_tip);
            }
        }
        if self.header.is_some() {
            self.fit_header();
        }
    }

    pub fn check_for_updates(&mut self) {
        self.run_update(false, false);
    }

    pub fn check_for_updates_inline(&mut self) {
        self.run_update(true, false);
    }

    pub fn download_update(&mut self) {
        self.run_update(false, true);
    }

    pub fn download_update_inline(&mut self) {
        self.run_update(true, true);
    }

    pub fn run_update(&mut self, inline: bool, download: bool) {
        self.upd.inline = inline;
        if !self.upd.busy {
            self.upd.busy = true;
            self.upd.download = download;
            self.upd.pct = -1.0;
            self.upd.tag.clear();
            self.upd.ready = false;
            self.upd.err = None;
            self.upd.title = if download {
                "Downloading the update…".to_string()
            } else {
                "Checking for updates…".to_string()
            };
            let hub = self.hub.clone();
            if let Some(pv) = self.pinned() {
                std::thread::spawn(move || {
                    let updater = hub.mu.lock().updater.clone();
                    let (tag, ready, err) = match updater {
                        None => (String::new(), false, Some("updates are not configured".to_string())),
                        Some(u) => {
                            if download {
                                let pv_p = pv.clone();
                                match u.check_and_stage(&move |got, total| {
                                    let pv2 = pv_p.clone();
                                    pv2.update(move |v| {
                                        v.borrow_mut().on_update_progress("", got, total);
                                    });
                                }) {
                                    Ok(t) => (t, true, None),
                                    Err(e) => (String::new(), false, Some(e.to_string())),
                                }
                            } else {
                                let auto = !hub.settings().updates_off;
                                if auto {
                                    let pv_p = pv.clone();
                                    match u.check_and_stage(&move |got, total| {
                                        let pv2 = pv_p.clone();
                                        pv2.update(move |v| {
                                            v.borrow_mut().on_update_progress("", got, total);
                                        });
                                    }) {
                                        Ok(t) => (t.clone(), !t.is_empty(), None),
                                        Err(e) => (String::new(), false, Some(e.to_string())),
                                    }
                                } else {
                                    match u.latest_tag() {
                                        Ok(t) => (t, false, None),
                                        Err(e) => (String::new(), false, Some(e.to_string())),
                                    }
                                }
                            }
                        }
                    };
                    pv.update(move |v| v.borrow_mut().finish_update(&tag, ready, err));
                });
            }
        }
        if inline {
            self.draw_update_inline();
        } else {
            self.show_update_dialog();
        }
    }

    pub fn on_update_progress(&mut self, tag: &str, got: i64, total: i64) {
        if !self.upd.busy {
            return;
        }
        let title = format!("Downloading {}…", tag.trim_start_matches('v'));
        self.upd.pct = if total > 0 {
            got as f64 / total as f64
        } else {
            -1.0
        };
        if self.upd.inline {
            self.upd.title = title;
            self.draw_update_inline();
        } else if self.dialog.is_none() || self.dialog != self.upd.dlg {
            self.upd.title = title;
        } else if self.upd.title != title || (self.upd.pct >= 0.0) != self.upd.bar.is_some() {
            self.upd.title = title;
            self.show_update_dialog();
        } else if let Some(bar) = &self.upd.bar {
            bar.set_prop("value", self.upd.pct);
            if let Some(pl) = &self.upd.pct_label {
                pl.set_text(percent(self.upd.pct));
            }
        }
    }

    pub fn show_update_dialog(&mut self) {
        self.upd.bar = None;
        self.upd.pct_label = None;
        let d = dialog(&self.upd.title).card_size(460.0, 130.0);
        if self.upd.pct >= 0.0 {
            let bar = progress(self.upd.pct);
            let pct_label = label(percent(self.upd.pct)).font_size(13.0).color("$inkDim");
            d.card_size(460.0, 150.0).add(
                vstack()
                    .gap(6.0)
                    .align(Align::Stretch)
                    .anchor(A {
                        left: px(20.0),
                        right: px(20.0),
                        top: px(16.0),
                        ..A::default()
                    })
                    .kids([bar.clone(), pct_label.clone()]),
            );
            self.upd.bar = Some(bar);
            self.upd.pct_label = Some(pct_label);
        }
        d.add(
            button("Hide")
                .anchor(A {
                    right: px(20.0),
                    bottom: px(20.0),
                    ..A::default()
                })
                .on_click(self.cb(View::close_dialog)),
        );
        self.show_dialog(d.clone());
        self.upd.dlg = Some(d);
    }

    pub fn finish_update(&mut self, tag: &str, ready: bool, err: Option<String>) {
        self.upd.busy = false;
        self.upd.tag = tag.to_string();
        self.upd.ready = ready;
        self.upd.err = err.clone();
        if self.upd.inline {
            self.draw_update_inline();
            return;
        }
        if self.dialog.is_none() || self.dialog != self.upd.dlg {
            return;
        }
        let ver = self
            .hub
            .mu
            .lock()
            .updater
            .as_ref()
            .map(|u| u.version())
            .unwrap_or_else(|| "dev".to_string());
        let have = format!("You have version {}.", ver.trim_start_matches('v'));
        let next = tag.trim_start_matches('v');
        if let Some(e) = &err {
            if self.upd.download {
                self.update_dialog("Could not download the update", &plain_update_err(e), vec![]);
            } else {
                self.update_dialog("Could not check for updates", &plain_update_err(e), vec![]);
            }
        } else if tag.is_empty() {
            self.update_dialog("Switchboard is up to date.", &have, vec![]);
        } else if ready {
            let rb = self.restart_button(tag);
            self.upd.restart_btn = Some(rb.clone());
            self.update_dialog(
                &format!("Switchboard {next} is ready"),
                &format!("{have} Restart Switchboard to update."),
                vec![
                    button("Later").on_click(self.cb(View::close_dialog)),
                    rb,
                ],
            );
            self.upd.ready_dlg = self.dialog.clone();
        } else {
            self.update_dialog(
                &format!("Switchboard {next} is available"),
                &format!("{have} Automatic updates are off."),
                vec![
                    button("Later").on_click(self.cb(View::close_dialog)),
                    button("Update")
                        .primary()
                        .on_click(self.cb(View::download_update)),
                ],
            );
        }
    }

    pub fn update_inline_text(&self) -> String {
        let u = &self.upd;
        let next = u.tag.trim_start_matches('v');
        if u.busy && u.pct >= 0.0 {
            return format!("{} {}", u.title, percent(u.pct));
        }
        if u.busy {
            return u.title.clone();
        }
        if let Some(err) = &u.err {
            if u.download {
                return format!("Could not download the update. {}", plain_update_err(err));
            }
            return format!("Could not check for updates. {}", plain_update_err(err));
        }
        if !u.inline {
            return String::new();
        }
        if u.tag.is_empty() {
            return "Switchboard is up to date.".to_string();
        }
        if u.ready {
            return format!("Switchboard {next} is ready. Restart Switchboard to update.");
        }
        format!("Switchboard {next} is available. Automatic updates are off.")
    }

    pub fn draw_update_inline(&mut self) {
        let (Some(box_), Some(ctl)) = (self.upd.box_.clone(), self.upd.ctl.clone()) else {
            return;
        };
        box_.clear();
        ctl.clear();
        if !self.upd.inline {
            ctl.add(button("Check now").on_click(self.cb(View::check_for_updates_inline)));
            return;
        }
        let s = self.update_inline_text();
        if !s.is_empty() {
            box_.add(label(s).font_size(12.0).color("$inkDim").wrap());
        }
        if self.upd.busy && self.upd.pct >= 0.0 {
            box_.add(progress(self.upd.pct).w(160.0));
        }
        if !self.upd.busy && self.upd.err.is_none() && !self.upd.tag.is_empty() {
            if self.upd.ready {
                let tag = self.upd.tag.clone();
                ctl.add(self.restart_button(&tag));
            } else {
                ctl.add(
                    button("Update")
                        .primary()
                        .on_click(self.cb(View::download_update_inline)),
                );
            }
        }
        ctl.add(button("Check now").on_click(self.cb(View::check_for_updates_inline)));
    }

    pub fn restart_button(&self, tag: &str) -> Node {
        let tag_s = tag.to_string();
        let me = self.weak();
        let b = button("Restart").primary().on_click(move || {
            if let Some(v) = me.upgrade() {
                v.borrow_mut().confirm_restart(&tag_s);
            }
        });
        if self.hub.restarting.load(Ordering::SeqCst) {
            b.set_label("Restarting…").set_disabled(true);
        }
        b
    }

    pub fn sync_update_restart(&self) {
        let Some(rb) = &self.upd.restart_btn else {
            return;
        };
        if self.dialog.is_none() || self.dialog != self.upd.ready_dlg {
            return;
        }
        if self.hub.restarting.load(Ordering::SeqCst) {
            rb.set_label("Restarting…").set_disabled(true);
        } else {
            rb.set_label("Restart").set_disabled(false);
        }
    }

    pub fn update_dialog(&mut self, title: &str, body: &str, mut buttons: Vec<Node>) {
        if buttons.is_empty() && !body.is_empty() {
            buttons.push(button("OK").primary().on_click(self.cb(View::close_dialog)));
        }
        let h = if !body.is_empty() { 170.0 } else { 110.0 };
        let d = dialog(title).card_size(460.0, h);
        if !body.is_empty() {
            d.add(
                label(body)
                    .font_size(13.0)
                    .color("$inkDim")
                    .wrap()
                    .anchor(A {
                        left: px(20.0),
                        right: px(20.0),
                        top: px(16.0),
                        ..A::default()
                    }),
            );
        }
        if !buttons.is_empty() {
            d.add(
                hstack()
                    .gap(8.0)
                    .anchor(A {
                        right: px(20.0),
                        bottom: px(20.0),
                        ..A::default()
                    })
                    .kids(buttons),
            );
        }
        self.show_dialog(d);
    }

    /// Port of Go `(v *View) restartToUpdate()`.
    pub fn restart_to_update(&mut self) {
        let tag = hub_update_ready(&self.hub);
        self.confirm_restart(&tag);
    }

    /// Port of Go `(v *View) confirmRestart(tag)` (view.go).
    pub fn confirm_restart(&mut self, tag: &str) {
        if tag.is_empty() || self.hub.restarting.load(Ordering::SeqCst) {
            return;
        }
        let names = hub_mid_turn(&self.hub);
        if names.is_empty() && !hub_restart_busy(&self.hub) {
            if self.dialog.is_none() || self.dialog != self.upd.ready_dlg {
                self.close_dialog();
            }
            self.spawn_restart_now();
            return;
        }
        let mut head = if names.is_empty() {
            "Restarting stops a session that is waiting on you or running helpers.".to_string()
        } else {
            "Restarting stops the turn these sessions are in. You can resume them after."
                .to_string()
        };
        let waiting = self.hub.idle_restart.load(Ordering::SeqCst);
        let idle = if waiting {
            head = format!("Switchboard will restart once every session is idle. {head}");
            button("Don't restart").on_click(self.cb(|v| {
                v.close_dialog();
                hub_cancel_idle_restart(&v.hub);
            }))
        } else {
            button("Restart when idle").primary().on_click(self.cb(|v| {
                v.close_dialog();
                hub_restart_when_idle(&v.hub);
            }))
        };
        let d = dialog(format!(
            "Restart to update to {}?",
            tag.trim_start_matches('v')
        ))
        .card_size(480.0, 168.0 + 18.0 * names.len() as f64)
        .kids([
            vstack()
                .gap(8.0)
                .align(Align::Stretch)
                .anchor(A {
                    left: px(20.0),
                    right: px(20.0),
                    top: px(16.0),
                    ..A::default()
                })
                .kids([
                    label(head).font_size(13.0).color("$inkDim").wrap(),
                    label(names.join("\n")).font_size(13.0).wrap(),
                ]),
            hstack()
                .gap(8.0)
                .anchor(A {
                    right: px(20.0),
                    bottom: px(20.0),
                    ..A::default()
                })
                .kids([
                    button("Cancel").on_click(self.cb(View::close_dialog)),
                    button("Restart now").on_click(self.cb(|v| {
                        v.close_dialog();
                        hub_cancel_idle_restart(&v.hub);
                        v.spawn_restart_now();
                    })),
                    idle,
                ]),
        ]);
        self.show_dialog(d);
    }

    fn spawn_restart_now(&self) {
        let hub = self.hub.clone();
        let pv = self.pinned();
        std::thread::spawn(move || {
            let restart = hub.mu.lock().restart.clone();
            let err = match restart {
                Some(f) => f().err().map(|e| e.to_string()),
                None => Some("restart is not configured".to_string()),
            };
            if let Some(err) = err {
                if let Some(pv) = pv {
                    pv.update(move |v| v.borrow_mut().on_restart_failed(&err));
                }
            }
        });
    }

    pub fn on_restart_failed(&mut self, err: &str) {
        let d = dialog("Could not update").card_size(460.0, 190.0).kids([
            label(restart_failure_text(err))
                .font_size(13.0)
                .color("$inkDim")
                .wrap()
                .anchor(A {
                    left: px(20.0),
                    right: px(20.0),
                    top: px(16.0),
                    ..A::default()
                }),
            button("OK")
                .primary()
                .anchor(A {
                    right: px(20.0),
                    bottom: px(20.0),
                    ..A::default()
                })
                .on_click(self.cb(View::close_dialog)),
        ]);
        self.show_dialog(d);
    }

    // ------------------------------------------------------------ ViewSink handlers (on session thread)

    pub fn on_agent_added(&mut self, a: &Arc<Agent>) {
        if !self.tiles.contains_key(&a.uid) {
            self.add_tile(a);
            if let Some(h) = self.hooks.wall.clone() {
                h.layout_wall(self);
            }
            self.sync_empty();
            self.refresh_summary();
        }
        self.refresh_ui();
    }

    pub fn on_agent_removed(&mut self, a: &Arc<Agent>) {
        if let Some(h) = self.hooks.focus.clone() {
            h.drop_term(self, a);
        }
        if self.remove_tile(a) {
            self.sync_empty();
            self.refresh_summary();
        }
        self.refresh_ui();
    }

    pub fn on_agent_changed(&mut self, a: &Arc<Agent>, snap: Snapshot) {
        if Arc::ptr_eq(a, &self.hub.dispatcher) {
            self.update_dispatcher(&snap);
        }
        if let Some(h) = self.hooks.wall.clone() {
            h.update_tile(self, a, &snap);
        }
        if let Some(h) = self.hooks.focus.clone() {
            h.finish_changed(self, a, &snap);
        }
        if self.focus.is_some() {
            self.update_row(a, &snap);
            if let Some(h) = self.hooks.focus.clone() {
                if h.focus_agent(self).is_some_and(|fa| Arc::ptr_eq(&fa, a)) {
                    h.focus_update(self, &snap);
                }
            }
        }
        self.refresh_summary();
        self.refresh_ui();
        if let Some(h) = self.hooks.wall.clone() {
            h.sync_idle(self);
        }
    }

    pub fn on_settings_changed(&mut self, set: Settings) {
        let theme_changed = set.theme != self.set.theme
            || theme_tokens_for(&set, &set.theme) != theme_tokens_for(&self.set, &set.theme);
        self.set = set.clone();
        self.draw_update();
        if let Some(h) = self.hooks.wall.clone() {
            h.sync_operator_ui(self);
        }
        self.sync_menu_bar();
        if theme_changed {
            self.apply_theme(&set);
        }
        if let Some(h) = self.hooks.settings.clone() {
            h.settings_refresh(self, &set);
        }
        if let Some(h) = self.hooks.focus.clone() {
            h.focus_load_finish(self);
        }
        if self.load_ui() {
            self.apply_ui();
        } else {
            self.refresh_ui();
        }
        if let Some(h) = self.hooks.wall.clone() {
            h.sync_idle(self);
        }
    }

    pub fn on_update_changed(&mut self) {
        self.draw_update();
        self.draw_update_inline();
        self.sync_update_restart();
        self.refresh_ui();
    }
}

/// Port of Go `shortcutsHint(open)` (view.go).
pub fn shortcuts_hint(open: impl Fn() + 'static) -> Node {
    panel()
        .w(text_w("Shortcuts", 11.0, false) + kbd_w("?") + 22.0)
        .h(24.0)
        .radius(6.0)
        .kids([
            hstack()
                .gap(5.0)
                .align(Align::Center)
                .anchor(A {
                    left: px(6.0),
                    center_y: px(0.0),
                    ..A::default()
                })
                .kids([
                    kbd("?"),
                    label("Shortcuts").font_size(11.0).color("$inkFaint"),
                ]),
            glass()
                .hover_fill("$hover")
                .anchor(fill())
                .tip("Every keyboard shortcut")
                .on_pick(move |_, _, _| open()),
        ])
}

/// Port of Go `dispatcherLines(text, width)` (view.go).
pub fn dispatcher_lines(text: &str, width: f64) -> Vec<String> {
    let mut lines = wrap_lines(text, 12.0, width);
    if lines.len() > D_MSG_MAX {
        lines.truncate(D_MSG_MAX);
        let last = &lines[D_MSG_MAX - 1];
        let len = last.chars().count();
        lines[D_MSG_MAX - 1] = clip(last, len.saturating_sub(1));
    }
    lines
}

/// Port of Go `windowTitle(need)` (view.go).
pub fn window_title(need: usize) -> String {
    if need == 0 {
        "Switchboard".to_string()
    } else {
        format!("Switchboard ({}: {need})", state_word("need"))
    }
}

pub const COUNT_GAP: &str = "     ";

/// Port of Go `compactCounts(count)` (view.go).
pub fn compact_counts(count: &HashMap<String, usize>) -> Vec<Span> {
    let mut spans = Vec::new();
    for (k, tok) in [("need", "stNeed"), ("work", "stWork"), ("done", "stReady")] {
        let n = *count.get(k).unwrap_or(&0);
        if n == 0 {
            continue;
        }
        if !spans.is_empty() {
            spans.push(Span::new(COUNT_GAP));
        }
        spans.push(Span::new("● ").color(format!("${tok}")));
        spans.push(Span::new(format!("{} {n}", state_word(k))));
    }
    spans
}

pub fn percent(f: f64) -> String {
    format!("{}%", (f * 100.0) as i64)
}

pub fn plain_update_err(err: &str) -> String {
    if err.contains("deadline exceeded") || err.contains("timed out") {
        return "It took too long. Try again later.".to_string();
    }
    if err.contains("dns") || err.contains("connection refused") || err.contains("network") {
        return "Switchboard could not reach the release server. Check your internet connection."
            .to_string();
    }
    sentence(err)
}

pub fn sentence(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => format!("{}{}.", c.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

pub fn restart_failure_text(err: &str) -> String {
    format!("{err}. Switchboard is still running the current version.")
}

// ---------------------------------------------------------------- Hub helpers (free fns over &Arc<Hub>)

pub fn hub_update_settings(hub: &Arc<Hub>, f: impl FnOnce(&mut Settings)) {
    {
        let mut inner = hub.mu.lock();
        f(&mut inner.settings);
    }
    hub.each(|v| v.settings_changed());
    hub.save();
}

pub fn hub_rename(hub: &Arc<Hub>, a: &Arc<Agent>, title: &str) {
    a.mu.lock().meta.title = title.to_string();
    a.changed();
    hub.save();
}

pub fn hub_bar_draft(hub: &Arc<Hub>) -> Draft {
    hub.mu.lock().bar_draft.clone()
}

pub fn hub_set_bar_draft(hub: &Arc<Hub>, d: Draft) {
    hub.mu.lock().bar_draft = d;
}

pub fn hub_take_interrupted(hub: &Arc<Hub>) -> Vec<Arc<Agent>> {
    std::mem::take(&mut hub.mu.lock().interrupted)
}

pub fn hub_take_launch_update_failure(hub: &Arc<Hub>) -> String {
    std::mem::take(&mut hub.mu.lock().launch_update_failure)
}

pub fn hub_take_link(hub: &Arc<Hub>) -> Option<InstallLink> {
    hub.mu.lock().link.take()
}

pub fn hub_limits(hub: &Arc<Hub>) -> BTreeMap<String, Limits> {
    hub.mu.lock().limits.clone()
}

pub fn hub_goal_done(hub: &Arc<Hub>, goal: &str) -> bool {
    !goal.is_empty() && hub.mu.lock().done_goals.contains_key(goal)
}

pub fn hub_goal_sessions(hub: &Arc<Hub>, goal: &str) -> Vec<Arc<Agent>> {
    if goal.is_empty() {
        return Vec::new();
    }
    hub.agents()
        .into_iter()
        .filter(|a| a.meta().goal == goal)
        .collect()
}

pub fn hub_active_ui(hub: &Arc<Hub>) -> (String, Vec<u8>) {
    let i = hub.mu.lock();
    let name = i.settings.interface.clone();
    if name.is_empty() {
        return (String::new(), Vec::new());
    }
    let Some(val) = i.settings.interfaces.get(&name) else {
        return (String::new(), Vec::new());
    };
    let raw = serde_json::to_vec(val).unwrap_or_default();
    (name, raw)
}

pub fn hub_use_ui(hub: &Arc<Hub>, f: impl FnOnce(&mut Settings)) {
    hub_update_settings(hub, f);
}

pub fn hub_update_ready(hub: &Arc<Hub>) -> String {
    hub.mu.lock().update_tag.clone()
}

pub fn hub_mid_turn(hub: &Arc<Hub>) -> Vec<String> {
    let mut names = Vec::new();
    for a in std::iter::once(hub.dispatcher.clone()).chain(hub.agents()) {
        let s = a.snapshot();
        if s.state == State::Working || s.state == State::Starting {
            names.push(s.meta.title);
        }
    }
    names
}

pub fn hub_restart_busy(hub: &Arc<Hub>) -> bool {
    for a in std::iter::once(hub.dispatcher.clone()).chain(hub.agents()) {
        let s = a.snapshot();
        if matches!(
            s.state,
            State::Working | State::Starting | State::NeedsYou | State::Background
        ) {
            return true;
        }
    }
    false
}

pub fn hub_restart_when_idle(hub: &Arc<Hub>) {
    hub.idle_restart.store(true, Ordering::SeqCst);
    hub.each(|v| v.update_changed());
}

pub fn hub_cancel_idle_restart(hub: &Arc<Hub>) {
    if hub.idle_restart.swap(false, Ordering::SeqCst) {
        hub.each(|v| v.update_changed());
    }
}

pub fn hub_dispatcher_warning(hub: &Arc<Hub>) -> Option<String> {
    let fail = hub.mu.lock().disp.fail.clone();
    if fail.is_empty() {
        None
    } else {
        Some(fail)
    }
}

// ---------------------------------------------------------------- ViewBridge (Send + Sync ViewSink)

/// `Send + Sync` adapter between `Arc<Hub>` and a session-thread `View`.
/// Registered with `hub.attach(Arc::new(ViewBridge::new(pinned)))`.
pub struct ViewBridge {
    pinned: Pinned<ViewRef>,
    native: bool,
}

impl ViewBridge {
    pub fn new(pinned: Pinned<ViewRef>) -> Self {
        Self { pinned, native: false }
    }

    pub fn new_native(pinned: Pinned<ViewRef>, native: bool) -> Self {
        Self { pinned, native }
    }
}

impl ViewSink for ViewBridge {
    fn agent_added(&self, a: &AgentRef) {
        let a = a.clone();
        self.pinned
            .update(move |v| v.borrow_mut().on_agent_added(&a));
    }

    fn agent_removed(&self, a: &AgentRef) {
        let a = a.clone();
        self.pinned
            .update(move |v| v.borrow_mut().on_agent_removed(&a));
    }

    fn agent_changed(&self, a: &AgentRef) {
        let snap = a.snapshot();
        let a = a.clone();
        self.pinned
            .update(move |v| v.borrow_mut().on_agent_changed(&a, snap));
    }

    fn archived_changed(&self) {
        self.pinned
            .update(move |v| v.borrow_mut().archived_changed());
    }

    fn cue(&self, _a: &AgentRef, kind: Cue) {
        if kind != Cue::NeedsYou {
            return;
        }
        self.pinned.update(move |v| {
            let mut v = v.borrow_mut();
            v.play(sound_need());
            v.refresh_ui();
        });
    }

    fn goals_changed(&self) {
        self.pinned.update(move |v| {
            let mut v = v.borrow_mut();
            if let Some(h) = v.hooks.wall.clone() {
                h.layout_wall(&mut v);
            }
            if v.done_open() {
                v.draw_done_goals();
            }
            v.refresh_ui();
        });
    }

    fn settings_changed(&self) {
        self.pinned.update(move |v| {
            let set = v.borrow().hub.settings();
            v.borrow_mut().on_settings_changed(set);
        });
    }

    fn update_changed(&self) {
        self.pinned
            .update(move |v| v.borrow_mut().on_update_changed());
    }

    fn update_progress(&self, tag: &str, got: i64, total: i64) {
        let tag = tag.to_string();
        self.pinned
            .update(move |v| v.borrow_mut().on_update_progress(&tag, got, total));
    }

    fn restart_failed(&self, err: &str) {
        let err = err.to_string();
        self.pinned
            .update(move |v| v.borrow_mut().on_restart_failed(&err));
    }

    fn changes_ready(&self, a: &AgentRef) {
        let a = a.clone();
        self.pinned
            .update(move |v| v.borrow_mut().changes_ready(&a));
    }

    fn show_link(&self, kind: &str, id: &str) {
        let link = InstallLink {
            kind: kind.to_string(),
            id: id.to_string(),
        };
        self.pinned.update(move |v| {
            let mut v = v.borrow_mut();
            if let Some(h) = v.hooks.settings.clone() {
                h.show_link(&mut v, link);
            }
        });
    }

    fn is_native(&self) -> bool {
        self.native
    }

    fn notify_if_unfocused(&self, title: &str, body: &str) {
        if !self.native {
            return;
        }
        let title = title.to_string();
        let body = body.to_string();
        self.pinned.update(move |v| {
            let focused = v.borrow().s.as_ref().is_some_and(Session::focused);
            if !focused {
                let _ = sb_platform::notify(&title, &body);
            }
        });
    }

    fn limits_changed(&self) {
        self.pinned.update(move |v| {
            let mut v = v.borrow_mut();
            if let Some(h) = v.hooks.wall.clone() {
                h.draw_limits(&mut v);
            }
            v.fit_header();
            v.refresh_ui();
        });
    }

    fn hosts_changed(&self) {
        self.pinned.update(move |v| {
            let agents = v.borrow().hub.agents();
            let pv = v.borrow().pinned();
            if let Some(pv) = pv {
                for a in agents {
                    let snap = a.snapshot();
                    pv.update(move |v| v.borrow_mut().on_agent_changed(&a, snap));
                }
            }
        });
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Port of Go `mountView(hub, native)`.
pub fn mount_view(hub: Arc<Hub>, native: bool) -> caution::MountFunc {
    Arc::new(move |s: &Session| {
        let v = View::new(Some(s.clone()), hub.clone(), native);
        if native {
            sb_platform::set_dock_icon(crate::icons::APP_ICON);
        }
        let root = v.borrow_mut().build();
        let pv = v.borrow().pinned().expect("session pinned");
        let bridge: Arc<dyn ViewSink> = Arc::new(ViewBridge::new_native(pv.clone(), native));
        hub.attach(bridge.clone());
        if hub.first_run.swap(false, Ordering::SeqCst) {
            v.borrow_mut().start_tour();
        }
        let _ = sb_platform::report_started();
        if let Some(cmd) = v.borrow().cmd.clone() {
            s.update(move || caret_to_end(&cmd));
        }
        let interrupted = hub_take_interrupted(&hub);
        if !interrupted.is_empty() {
            let mut vb = v.borrow_mut();
            if let Some(h) = vb.hooks.settings.clone() {
                h.confirm_resume(&mut vb, interrupted);
            }
        }
        let failure = hub_take_launch_update_failure(&hub);
        if !failure.is_empty() {
            v.borrow_mut()
                .update_dialog("Could not update", &format!("{failure}."), vec![]);
        }

        let done = s.done();
        let hub_bg = hub.clone();
        std::thread::spawn(move || {
            let rx = done.receiver();
            loop {
                match rx.recv_timeout(Duration::from_secs(1)) {
                    Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        hub_bg.detach(&bridge);
                        pv.update(|v| {
                            let mut v = v.borrow_mut();
                            if let Some(h) = v.hooks.focus.clone() {
                                h.focus_stop_web(&mut v);
                            }
                        });
                        return;
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        pv.update(|v| v.borrow_mut().tick());
                    }
                }
            }
        });

        root
    })
}

#[cfg(test)]
mod wiring_tests {
    use super::*;
    use crate::changes_view::{set_cached_changes, Changes, ChangesPane};
    use crate::focus::FocusView;
    use sb_core::{DiffLine, FileDiff, Meta, Operator};

    #[test]
    fn view_new_installs_all_sibling_hooks_and_wires_cross_module_flows() {
        let hub = Hub::new(BTreeMap::new(), "");
        {
            let mut i = hub.mu.lock();
            i.settings.operators.push(Operator {
                id: "op-bob".into(),
                name: "Bob".into(),
                specialty: "Rust backends".into(),
                ..Default::default()
            });
            i.done_goals
                .insert("ship-v1".into(), sb_core::time::clock::now());
        }
        let a1 = Agent::new(
            Arc::downgrade(&hub),
            Meta {
                id: "s1".into(),
                title: "Alpha".into(),
                repo: "/repo".into(),
                cwd: "/repo".into(),
                goal: "ship-v1".into(),
                operator: "op-bob".into(),
                ..Default::default()
            },
        );
        let a2 = Agent::new(
            Arc::downgrade(&hub),
            Meta {
                id: "s2".into(),
                title: "Beta".into(),
                repo: "/repo".into(),
                cwd: "/repo".into(),
                operator: "op-bob".into(),
                ..Default::default()
            },
        );
        {
            let mut i1 = a1.mu.lock();
            i1.state = State::Working;
            i1.meta.touched.insert("src/main.rs".into(), "edit".into());
            let mut i2 = a2.mu.lock();
            i2.state = State::Working;
            i2.meta.touched.insert("src/main.rs".into(), "edit".into());
        }
        {
            let mut i = hub.mu.lock();
            i.agents.push(a1.clone());
            i.agents.push(a2.clone());
        }

        let vr = View::new(None, hub.clone(), false);
        {
            let v = vr.borrow();
            assert!(v.hooks.wall.is_some(), "WallHooks auto-installed");
            assert!(v.hooks.focus.is_some(), "FocusHooks auto-installed");
            assert!(v.hooks.settings.is_some(), "SettingsHooks auto-installed");
            assert!(v.hooks.panels.is_some(), "PanelHooks auto-installed");
        }

        // Build complete root UI tree with all hooks installed.
        let _root = vr.borrow_mut().build();

        // 1. PanelHooks::badges_for reports cross-session overlap.
        let flags = {
            let v = vr.borrow();
            let ph = v.hooks.panels.clone().unwrap();
            ph.badges_for(&v, &a1)
        };
        assert!(
            flags
                .iter()
                .any(|f| !f.glyph.is_empty() && f.tip.contains("Beta") && f.tip.contains("src/main.rs")),
            "expected overlap badge for src/main.rs, got {flags:?}"
        );

        // 2. FocusHooks + ChangesPane wiring (show_focus -> chg -> changes_ready -> focus_step_changes).
        {
            let mut v = vr.borrow_mut();
            let fh = v.hooks.focus.clone().unwrap();
            fh.show_focus(&mut v, &a1);
            let fv = v.focus.get::<FocusView>().expect("FocusView active");
            // Both the focus header and left rail row show the operator badge ("Bob"),
            // and the focus header keeps the provider pill alongside it.
            let focus_op_texts: Vec<String> = crate::ui_render::test_helpers::ui_texts(&fv.borrow().op.box_);
            assert!(
                focus_op_texts.iter().any(|t| t == "Bob"),
                "expected operator badge in focus header, got {focus_op_texts:?}"
            );
            assert!(
                fv.borrow().agent_chip.prop_f64("width").unwrap_or(0.0) > 0.0,
                "expected provider chip alongside operator badge in focus header"
            );
            let rail_row = v.rows.get(&a2.uid).expect("rail row present");
            let rail_op_texts: Vec<String> = crate::ui_render::test_helpers::ui_texts(&rail_row.op.box_);
            assert!(
                rail_op_texts.iter().any(|t| t == "Bob"),
                "expected operator badge in left rail row, got {rail_op_texts:?}"
            );
            let chg = fv.borrow().chg.clone();
            assert!(chg.is_some(), "FocusView must construct ChangesPane");
            let chg = chg.unwrap();
            ChangesPane::build(&chg);
            let node = chg.borrow().node.clone().unwrap();
            chg.borrow().host.host_node.add(node);
            set_cached_changes(
                &hub,
                &a1,
                Changes {
                    files: vec![
                        FileDiff {
                            path: "src/a.rs".into(),
                            status: b'M',
                            added: 1,
                            lines: vec![
                                DiffLine { kind: b'@', text: "@@ -1 +1 @@".into(), ..Default::default() },
                                DiffLine { kind: b'+', new: 1, text: "a".into(), ..Default::default() },
                            ],
                            ..Default::default()
                        },
                        FileDiff {
                            path: "src/b.rs".into(),
                            status: b'A',
                            added: 1,
                            lines: vec![
                                DiffLine { kind: b'@', text: "@@ -0,0 +1 @@".into(), ..Default::default() },
                                DiffLine { kind: b'+', new: 1, text: "b".into(), ..Default::default() },
                            ],
                            ..Default::default()
                        },
                    ],
                    added: 2,
                    ..Default::default()
                },
            );
            v.changes_ready(&a1);
            assert_eq!(chg.borrow().sel, "src/a.rs");
            assert!(fh.focus_step_changes(&mut v, 1));
            assert_eq!(chg.borrow().sel, "src/b.rs");
            fh.close_focus(&mut v);
        }

        // 3. BarPicker hooks work via FocusHooks.
        {
            let mut v = vr.borrow_mut();
            let fh = v.hooks.focus.clone().unwrap();
            fh.bar_pick_input(&mut v, "@bo");
            assert!(fh.bar_pick_open(&v, "@bo"));
            assert!(fh.bar_pick_tab(&mut v, false, "@bo", 3));
            assert!(!fh.bar_pick_open(&v, "@Bob "));
            fh.bar_pick_clear(&mut v);
        }

        // 4. Done goals screen + show_done_goal + operator_page + settings hooks.
        {
            let mut v = vr.borrow_mut();
            v.open_done_goals();
            assert!(v.done_open());
            v.show_done_goal("ship-v1");
            assert!(!v.done_open());
            assert_eq!(v.goal, "ship-v1");
            assert!(v.done_filter);

            // open_operator_page dispatches directly to operators_view::open_operator.
            v.open_operator_page("op-bob");
            assert!(v.dialog.is_some());
            v.close_dialog();

            // SettingsHooks open_palette / open_shortcuts / confirm_resume work.
            let sh = v.hooks.settings.clone().unwrap();
            sh.open_palette(&mut v);
            assert!(v.dialog.is_some());
            v.close_dialog();
            sh.open_shortcuts(&mut v);
            assert!(v.dialog.is_some());
            v.close_dialog();
            sh.confirm_resume(&mut v, vec![a1.clone()]);
            assert!(v.dialog.is_some());
            v.close_dialog();
        }
    }
}
