//! Port of newbar.go: the New session bar (prompt, recent folders, option chips and their
//! choice menus), plus `blurBehind` / `unblur` and `newbar_test.go` parity tests.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use caution::gfx::FontOpts;
use caution::{
    button, dialog, glass, hstack, label, panel, px, scroll, text_field, textarea, vstack, Align,
    Node, A, FX,
};
use sb_core::accounts::{account_key, account_label, best_room, room_of, AccountRoom};
use sb_core::effort::efforts as provider_efforts;
use sb_core::models::{codex_model_names, static_model_names};
use sb_core::place::{expand_home, home_dir};
use sb_core::providers::{agents_here, provider_name, PROVIDERS};
use sb_core::{Hub, Meta, Settings, CLOUD_HOST};

use crate::icons::{
    IC_BOT, IC_BRAIN, IC_BRANCH, IC_CHECK, IC_FOLDER, IC_HAND, IC_PLUS, IC_SEARCH, IC_SERVER,
    IC_TARGET,
};
use crate::measure::{drawn_w, icon, kbd};
use crate::tile::go_base;
use crate::view::{
    fill, index_of, value_of, View, BYPASS_WARNING, MODES, MODE_HELP, MODE_LABELS,
};

pub const BAR_W: f64 = 680.0;
pub const BAR_TOP: f64 = 96.0;
pub const BAR_ROW_H: f64 = 32.0;
pub const BAR_HEAD_H: f64 = 28.0;
pub const BAR_FOOT_H: f64 = 44.0;
pub const BAR_ERR_H: f64 = 24.0;
pub const BAR_MAX_ROW: usize = 8;
pub const BAR_MENU_W: f64 = 380.0;

pub const HERE_TITLE: &str = "This machine";

/// Go `blurFrag`: the shader that blurs and dims the wall behind the bar.
pub const BLUR_FRAG: &str = r#"
vec4 effect(vec2 uv) {
  vec2 px = 1.0 / u_res;
  vec4 c = vec4(0.0);
  float t = 0.0;
  for (int x = -3; x <= 3; x++) {
    for (int y = -3; y <= 3; y++) {
      float w = exp(-float(x * x + y * y) / 6.0);
      c += src(uv + vec2(float(x), float(y)) * px * 2.5) * w;
      t += w;
    }
  }
  c /= t;
  c.rgb *= 0.7;
  return c;
}"#;

/// Go `barLayer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BarLayer {
    #[default]
    Base,
    Choice,
}

/// Pure look fields of `BarItem` (used for layout calculations and tests).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BarItemLook {
    pub glyph: String,
    pub label: String,
    pub detail: String,
    pub value: String,
    pub detail_color: String,
    pub checked: bool,
    pub folder: bool,
    pub head: bool,
}

/// Go `barItem`.
#[derive(Clone, Default)]
pub struct BarItem {
    pub look: BarItemLook,
    pub run: Option<Rc<dyn Fn(&mut View)>>,
}

/// Go `promptRows`: how many rows the prompt needs at `cols` characters a row, 1 to `BAR_MAX_ROW`.
pub fn prompt_rows(text: &str, cols: i64) -> usize {
    let cols = cols.max(1) as usize;
    let mut n = 0;
    for line in text.split('\n') {
        n += 1usize.max(line.chars().count().div_ceil(cols));
    }
    n.clamp(1, BAR_MAX_ROW)
}

/// Go `menuSpot`: where a chip's choice menu goes, below the bar when it fits (or when
/// below has more room), else above.
pub fn menu_spot(want: f64, body_h: f64, bar_h: f64) -> (f64, f64) {
    const GAP: f64 = 6.0;
    const EDGE: f64 = 8.0;
    let below = body_h - (BAR_TOP + bar_h + GAP) - EDGE;
    let above = BAR_TOP - GAP - EDGE;
    if want <= below || below >= above {
        return (BAR_TOP + bar_h + GAP, want.min(below).max(0.0));
    }
    let h = want.min(above);
    (BAR_TOP - GAP - h, h)
}

/// Go `itemH`.
pub fn item_h_with(it: &BarItemLook, w: f64, measure: &dyn Fn(&str) -> f64) -> f64 {
    if it.head {
        return BAR_HEAD_H;
    }
    if it.detail.is_empty() || it.detail_color.is_empty() {
        return BAR_ROW_H;
    }
    let lines = (measure(&it.detail) / (w - 60.0).max(1.0)).ceil();
    34.0 + 15.0 * lines.max(1.0)
}

pub fn item_h(it: &BarItemLook, w: f64) -> f64 {
    item_h_with(it, w, &|s| drawn_w(s, 11.0, FontOpts::default()))
}

/// Go `listH`.
pub fn list_h(items: &[BarItem], w: f64) -> f64 {
    if items.is_empty() {
        return 0.0;
    }
    BAR_HEAD_H + 8.0 + items.iter().map(|it| item_h(&it.look, w)).sum::<f64>()
}

/// Go `newBar.topH`.
pub fn top_h(rows: usize) -> f64 {
    54.0 + (rows.saturating_sub(1) as f64) * 20.0
}

/// Go `newBar.menuX`.
pub fn menu_x(chip_x: Option<f64>) -> f64 {
    let x = chip_x.unwrap_or(BAR_W - BAR_MENU_W - 10.0);
    x.clamp(6.0, BAR_W - BAR_MENU_W - 6.0)
}

/// Go `chipW`.
pub fn chip_w(text: &str) -> f64 {
    drawn_w(
        text,
        11.0,
        FontOpts {
            weight: 550,
            ..Default::default()
        },
    ) + 32.0
}

/// Go `barChip`.
pub fn bar_chip(glyph: &str, text: &str, set: bool, h: f64, f: impl Fn() + 'static) -> Node {
    let (ic, ink) = if set {
        ("$accent", "$ink")
    } else {
        ("$inkFaint", "$inkDim")
    };
    let c = panel().w(chip_w(text)).h(h).bg("$panelAlt").radius(5.0).clips();
    if set {
        c.border("$controlEdge", 1.0);
    }
    c.kids([
        icon(glyph, 11.0, ic).anchor(A {
            left: px(8.0),
            center_y: px(0.0),
            ..A::default()
        }),
        label(text)
            .font_size(11.0)
            .weight(550)
            .color(ink)
            .single_line()
            .anchor(A {
                left: px(23.0),
                center_y: px(0.0),
                ..A::default()
            }),
        glass()
            .hover_fill("$hover")
            .anchor(fill())
            .on_pick(move |_, _, _| f()),
    ])
}

/// Go `goal` chip text, cut to 24 runes.
pub fn goal_chip_text(goal: &str) -> String {
    if goal.is_empty() {
        return "Goal".into();
    }
    if goal.chars().count() > 24 {
        return goal.chars().take(23).collect::<String>() + "…";
    }
    goal.to_string()
}

/// Go `sessionFolder(m)` (hub.go).
pub fn session_folder(m: &Meta) -> String {
    if !m.work_branch.is_empty() && !m.repo.is_empty() {
        m.repo.clone()
    } else {
        m.cwd.clone()
    }
}

/// Go `shortPath(p)` (agent.go).
pub fn short_path(p: &str) -> String {
    let home = home_dir();
    let mut s = if !home.is_empty() && p.starts_with(&home) {
        format!("~{}", &p[home.len()..])
    } else {
        p.to_string()
    };
    let parts: Vec<&str> = s.split('/').collect();
    if parts.len() > 4 {
        s = format!("…/{}", parts[parts.len() - 3..].join("/"));
    }
    s
}

/// Go `shortPathOn(on, p)` (hosts.go).
pub fn short_path_on(on: &str, p: &str) -> String {
    if on.is_empty() {
        return short_path(p);
    }
    let parts: Vec<&str> = p.split('/').collect();
    if parts.len() > 4 {
        return format!("…/{}", parts[parts.len() - 3..].join("/"));
    }
    p.to_string()
}

/// Go `(h *Hub) recentFolders(first)` (hub.go).
pub fn recent_folders(hub: &Hub, first: &str) -> Vec<String> {
    let mut metas: Vec<Meta> = hub.agents().into_iter().map(|a| a.snapshot().meta).collect();
    metas.sort_by(|a, b| b.created.cmp(&a.created));
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |p: &str| {
        if !p.is_empty() && seen.insert(p.to_string()) {
            out.push(p.to_string());
        }
    };
    add(first);
    let set = hub.settings();
    add(&set.last_cwd);
    for m in &metas {
        if m.host.is_empty() {
            add(&session_folder(m));
        }
    }
    out
}

/// Go `(h *Hub) recentFoldersOn(on)` (hosts_view.go).
pub fn recent_folders_on(hub: &Hub, on: &str) -> Vec<String> {
    let set = hub.settings();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |p: &str| {
        if !p.is_empty() && seen.insert(p.to_string()) {
            out.push(p.to_string());
        }
    };
    for a in hub.agents() {
        let m = a.snapshot().meta;
        if m.host == on {
            add(&session_folder(&m));
        }
    }
    if let Some(c) = set.hosts.iter().find(|c| c.name == on) {
        for r in &c.recent {
            add(r);
        }
        add(&c.folder);
    }
    out
}

/// Go `(h *Hub) newSessionHosts()` (hosts_view.go).
pub fn new_session_hosts(hub: &Hub) -> (Vec<String>, Vec<String>) {
    let set = hub.settings();
    let mut names = vec![String::new()];
    let mut labels = vec![HERE_TITLE.to_string()];
    for c in &set.hosts {
        let st = hub.hosts().host_state(&c.name);
        names.push(c.name.clone());
        labels.push(format!("{} ({st})", c.name));
    }
    names.push(CLOUD_HOST.to_string());
    labels.push("Cloud hand off".to_string());
    (names, labels)
}

fn hub_models_on(hub: &Hub, on: &str, provider: &str) -> Vec<String> {
    let p = if provider.is_empty() { "claude" } else { provider };
    let inner = hub.mu.lock();
    if !on.is_empty() {
        if let Some(by_p) = inner.host_models.get(on) {
            if let Some(ms) = by_p.get(p) {
                if !ms.is_empty() {
                    return ms.clone();
                }
            }
        }
    }
    if p == "claude" && !inner.claude_models.is_empty() {
        return inner.claude_models.clone();
    }
    drop(inner);
    if p == "codex" {
        return codex_model_names();
    }
    static_model_names(p)
}

fn hub_account_rooms(hub: &Hub, on: &str, provider: &str) -> Vec<AccountRoom> {
    let inner = hub.mu.lock();
    let accounts: &[sb_core::Account] = if on.is_empty() {
        &inner.settings.accounts
    } else {
        inner
            .settings
            .hosts
            .iter()
            .find(|h| h.name == on)
            .map(|h| h.accounts.as_slice())
            .unwrap_or(&[])
    };
    std::iter::once("")
        .chain(accounts.iter().map(|a| a.name.as_str()))
        .map(|name| {
            let key = account_key(provider, on, name);
            let room = match inner.limits.get(&key) {
                Some(l) => room_of(true, l.has_five, l.five, l.has_week, l.week),
                None => -1.0,
            };
            AccountRoom {
                name: name.to_string(),
                room,
            }
        })
        .collect()
}

/// Port of Go `newBar` (newbar.go), stored in `View.bar` (`ModuleSlot`).
pub struct NewBar {
    pub set: Settings,

    pub d: Node,
    pub wrap: Node,
    pub top: Node,
    pub divider: Node,
    pub list: Node,
    pub foot: Node,
    pub chips: Node,
    pub err_l: Node,
    pub start_btn: Node,
    pub prompt: Node,
    pub field: Option<Node>,
    pub menu: Node,
    pub menu_list: Node,
    pub menu_scroll: Node,

    pub top_key: String,
    pub list_key: String,
    pub menu_key: String,
    pub chip_key: String,
    pub menu_at: String,
    pub chip_x: HashMap<String, f64>,

    pub on: String,
    pub account: String,
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub mode: String,
    pub base: String,
    pub goal: String,
    pub folder: String,
    pub wt: bool,
    pub starting: bool,
    pub force_folders: bool,
    pub err_shown: bool,

    pub recent: Vec<String>,
    pub host_names: Vec<String>,
    pub host_labels: Vec<String>,
    pub agents: Vec<String>,
    pub agent_note: String,
    pub models: Vec<String>,
    pub efforts: Option<Vec<String>>,
    pub acc_names: Vec<String>,
    pub acc_labels: Vec<String>,
    pub acc_pick: usize,
    pub base_vals: Vec<String>,
    pub base_labels: Vec<String>,

    pub layer: BarLayer,
    pub last_head: String,
    pub choice: String,
    pub editing: String,
    pub items: Vec<BarItem>,
    pub rows: Vec<Option<Node>>,
    pub hi: usize,
    pub rows_n: usize,
    pub body_h: f64,
    pub body_w: f64,
    pub bases_gen: Arc<AtomicU64>,
}

impl NewBar {
    fn make_menu(v: &View) -> (Node, Node, Node) {
        let menu_list = vstack()
            .gap(0.0)
            .align(Align::Stretch)
            .no_fade()
            .w(BAR_MENU_W - 10.0);
        let menu_scroll = scroll()
            .no_fade()
            .anchor(A {
                left: px(4.0),
                right: px(4.0),
                top: px(2.0),
                bottom: px(2.0),
                ..A::default()
            })
            .kids([menu_list.clone()]);
        let menu = dialog("");
        menu.set_kids([menu_scroll.clone()]);
        menu.on_dismiss(v.cb(|v| v.bar_dismiss()));
        (menu, menu_list, menu_scroll)
    }

    pub fn new_menu(&mut self, v: &View) {
        let (m, ml, ms) = Self::make_menu(v);
        self.menu = m;
        self.menu_list = ml;
        self.menu_scroll = ms;
        self.menu_key.clear();
    }

    pub fn prompt_empty(&self) -> bool {
        value_of(&self.prompt).trim().is_empty()
    }

    pub fn folder_name(&self) -> String {
        let f = self.folder.trim();
        if f.is_empty() {
            return "Choose folder".into();
        }
        go_base(f)
    }

    pub fn folder_path(&self, p: &str) -> String {
        if self.on == CLOUD_HOST {
            short_path(p)
        } else {
            short_path_on(&self.on, p)
        }
    }

    pub fn show_folders(&self) -> bool {
        self.layer == BarLayer::Base
            && self.editing.is_empty()
            && (self.force_folders || self.prompt_empty())
    }

    pub fn folder_items(&self, _v: &View) -> Vec<BarItem> {
        let mut list = self.recent.clone();
        let f = self.folder.trim();
        if !f.is_empty() && !list.iter().any(|x| x == f) {
            list.insert(0, f.to_string());
        }
        let mut out = Vec::new();
        for p in list {
            let start_cb: Rc<dyn Fn(&mut View)> = Rc::new(|v: &mut View| v.bar_start());
            out.push(BarItem {
                look: BarItemLook {
                    glyph: IC_FOLDER.into(),
                    label: go_base(&p),
                    detail: self.folder_path(&p),
                    value: p,
                    folder: true,
                    ..Default::default()
                },
                run: Some(start_cb),
            });
        }
        out.push(BarItem {
            look: BarItemLook {
                glyph: IC_PLUS.into(),
                label: "Other folder…".into(),
                ..Default::default()
            },
            run: Some(Rc::new(|v: &mut View| v.bar_edit("path"))),
        });
        if cfg!(target_os = "macos") && self.on.is_empty() {
            out.push(BarItem {
                look: BarItemLook {
                    glyph: IC_SEARCH.into(),
                    label: "Browse…".into(),
                    ..Default::default()
                },
                run: Some(Rc::new(|v: &mut View| v.bar_browse())),
            });
        }
        out
    }

    pub fn choice_items(&self, _v: &View) -> Vec<BarItem> {
        let mut out: Vec<BarItem> = Vec::new();
        let make_pick = |lbl: String, on: bool, f: Rc<dyn Fn(&mut View)>| {
            BarItem {
                look: BarItemLook {
                    label: lbl,
                    checked: on,
                    ..Default::default()
                },
                run: Some(Rc::new(move |v: &mut View| {
                    f(v);
                    v.bar_close_menu();
                })),
            }
        };
        let make_section = |title: &str| BarItem {
            look: BarItemLook {
                label: title.to_string(),
                head: true,
                ..Default::default()
            },
            run: None,
        };

        match self.choice.as_str() {
            "agent" => {
                for p in &self.agents {
                    let p_clone = p.clone();
                    let cb: Rc<dyn Fn(&mut View)> = Rc::new(move |v: &mut View| v.bar_set_provider(&p_clone));
                    out.push(make_pick(provider_name(p).to_string(), *p == self.provider, cb));
                }
            }
            "model" => {
                let mut ms = vec!["Default".to_string()];
                ms.extend(self.models.iter().cloned());
                for (i, m) in ms.into_iter().enumerate() {
                    let checked = (i == 0 && self.model.is_empty()) || (i > 0 && m == self.model);
                    let val = if i == 0 { String::new() } else { m.clone() };
                    let cb: Rc<dyn Fn(&mut View)> = Rc::new(move |v: &mut View| v.bar_set_model(&val));
                    out.push(make_pick(m, checked, cb));
                }
                if let Some(effs) = &self.efforts {
                    out.push(make_section("Effort"));
                    let mut es = vec!["Default".to_string()];
                    es.extend(effs.iter().cloned());
                    for (i, e) in es.into_iter().enumerate() {
                        let checked =
                            (i == 0 && self.effort.is_empty()) || (i > 0 && e == self.effort);
                        let val = if i == 0 { String::new() } else { e.clone() };
                        let cb: Rc<dyn Fn(&mut View)> = Rc::new(move |v: &mut View| v.bar_set_effort(&val));
                        out.push(make_pick(e, checked, cb));
                    }
                }
            }
            "mode" => {
                for (i, &m) in MODES.iter().enumerate() {
                    let m_str = m.to_string();
                    let cb: Rc<dyn Fn(&mut View)> = Rc::new(move |v: &mut View| v.bar_set_mode(&m_str));
                    let mut item = make_pick(MODE_LABELS[i].to_string(), m == self.mode, cb);
                    if m == "bypassPermissions" {
                        item.look.detail = format!("{} {BYPASS_WARNING}", MODE_HELP[i]);
                        item.look.detail_color = "$stFail".into();
                    } else {
                        item.look.detail = MODE_HELP[i].into();
                        item.look.detail_color = "$inkFaint".into();
                    }
                    out.push(item);
                }
            }
            "worktree" => {
                out.push(make_pick(
                    "Same folder".into(),
                    !self.wt,
                    Rc::new(|v: &mut View| v.bar_set_wt(false)),
                ));
                out.push(make_pick(
                    "New worktree on a new branch".into(),
                    self.wt,
                    Rc::new(|v: &mut View| v.bar_set_wt(true)),
                ));
                if self.wt && !self.base_vals.is_empty() {
                    out.push(make_section("Base"));
                    for (i, l) in self.base_labels.iter().enumerate() {
                        let val = self.base_vals[i].clone();
                        let checked = val == self.base;
                        let cb: Rc<dyn Fn(&mut View)> = Rc::new(move |v: &mut View| v.bar_set_base(&val));
                        out.push(make_pick(l.clone(), checked, cb));
                    }
                }
            }
            "host" => {
                if self.host_names.len() > 1 {
                    for (i, l) in self.host_labels.iter().enumerate() {
                        let name = self.host_names[i].clone();
                        let checked = name == self.on;
                        let cb: Rc<dyn Fn(&mut View)> = Rc::new(move |v: &mut View| v.bar_set_host(&name));
                        out.push(make_pick(l.clone(), checked, cb));
                    }
                    if self.acc_names.len() >= 2 {
                        out.push(make_section("Account"));
                    } else {
                        return out;
                    }
                }
                for (i, l) in self.acc_labels.iter().enumerate() {
                    let cb: Rc<dyn Fn(&mut View)> = Rc::new(move |v: &mut View| v.bar_set_account(i));
                    out.push(make_pick(l.clone(), i == self.acc_pick, cb));
                }
            }
            _ => {}
        }
        out
    }

    pub fn choice_title(&self) -> &'static str {
        if self.choice == "host" && self.host_names.len() < 2 {
            return "Account";
        }
        match self.choice.as_str() {
            "agent" => "Agent",
            "model" => "Model",
            "mode" => "Permissions",
            "worktree" => "Worktree",
            "host" => "Host",
            _ => "",
        }
    }

    pub fn current_items(&self, v: &View) -> (Vec<BarItem>, &'static str) {
        if self.layer == BarLayer::Choice {
            return (self.choice_items(v), self.choice_title());
        }
        if self.show_folders() {
            return (self.folder_items(v), "Recent folders");
        }
        (Vec::new(), "")
    }

    fn folder_index(&self, items: &[BarItem]) -> usize {
        for (i, it) in items.iter().enumerate() {
            if it.look.folder && it.look.value == self.folder {
                return i;
            }
        }
        0
    }

    pub fn slot_w(&self, v: &View) -> f64 {
        let mut w = chip_w(&self.folder_name());
        for it in self.folder_items(v) {
            if it.look.folder {
                w = w.max(chip_w(&it.look.label));
            }
        }
        w.min(220.0)
    }

    pub fn render(&mut self, v: &View) {
        let (items, head) = self.current_items(v);
        if self.show_folders()
            && (head != self.last_head
                || self.hi >= items.len()
                || items[self.hi].look.folder)
        {
            self.hi = self.folder_index(&items);
        }
        self.last_head = head.to_string();
        if items.is_empty() {
            self.hi = 0;
        } else {
            self.hi = self.hi.min(items.len() - 1);
        }
        self.prompt.nav_keys(!items.is_empty());
        self.render_top(v);
        self.render_chips(v);
        if self.layer == BarLayer::Base {
            let mut list_key = std::mem::take(&mut self.list_key);
            let rows = self.render_rows(v, &self.list.clone(), &items, head, BAR_W - 12.0, &mut list_key);
            self.list_key = list_key;
            self.rows = rows;
            let mut menu_key = std::mem::take(&mut self.menu_key);
            self.render_rows(v, &self.menu_list.clone(), &[], "", 0.0, &mut menu_key);
            self.menu_key = menu_key;
        } else {
            let mut list_key = std::mem::take(&mut self.list_key);
            self.render_rows(v, &self.list.clone(), &[], "", 0.0, &mut list_key);
            self.list_key = list_key;
            let mut menu_key = std::mem::take(&mut self.menu_key);
            let rows = self.render_rows(v, &self.menu_list.clone(), &items, head, BAR_MENU_W - 8.0, &mut menu_key);
            self.menu_key = menu_key;
            self.rows = rows;
        }
        self.items = items;
        self.size();
    }

    fn render_top(&mut self, v: &View) {
        let inp = if !self.editing.is_empty() {
            self.field.clone().unwrap_or_else(|| self.prompt.clone())
        } else {
            self.prompt.clone()
        };
        let slot = self.slot_w(v);
        let rows = if self.editing.is_empty() {
            prompt_rows(&value_of(&self.prompt), ((BAR_W - slot - 40.0) / (14.0 * 0.52)) as i64)
        } else {
            1
        };
        self.rows_n = rows;
        let fname = self.folder_name();
        let key = format!("{fname}|{}|{rows}|{slot}", self.editing);
        if key == self.top_key {
            return;
        }
        self.top_key = key;
        let in_h = 34.0 + (rows.saturating_sub(1) as f64) * 20.0;
        self.prompt.rows(rows as i32);
        inp.h(in_h);
        let toggle = v.cb(|v| v.bar_toggle_folders());
        let ch = bar_chip(IC_FOLDER, &fname, true, 24.0, toggle);
        ch.w(chip_w(&fname).min(slot));
        self.top.h(in_h + 20.0).set_kids([
            ch.anchor(A {
                left: px(14.0),
                top: px(15.0),
                ..A::default()
            }),
            inp.anchor(A {
                left: px(slot + 26.0),
                right: px(14.0),
                top: px(10.0),
                ..A::default()
            }),
            self.divider.clone(),
        ]);
    }

    fn render_rows(
        &self,
        v: &View,
        into: &Node,
        items: &[BarItem],
        head: &str,
        w: f64,
        memo: &mut String,
    ) -> Vec<Option<Node>> {
        let mut k = format!("{head}|{}|{:?}|{w}", self.hi, self.layer);
        for it in items {
            k.push('|');
            k.push_str(&it.look.label);
            k.push_str(&it.look.value);
            k.push_str(&it.look.detail);
            if it.look.checked {
                k.push('1');
            }
        }
        if k == *memo {
            return self.rows.clone();
        }
        *memo = k;
        into.clear();
        if items.is_empty() {
            return Vec::new();
        }
        let hd = panel().h(BAR_HEAD_H).no_fade().kids([label(head.to_uppercase())
            .font_size(10.0)
            .weight(650)
            .color("$inkFaint")
            .anchor(A {
                left: px(12.0),
                bottom: px(6.0),
                ..A::default()
            })]);
        if self.layer != BarLayer::Base {
            hd.add(
                hstack()
                    .gap(5.0)
                    .align(Align::Center)
                    .anchor(A {
                        right: px(10.0),
                        bottom: px(4.0),
                        ..A::default()
                    })
                    .kids([
                        kbd("esc"),
                        label("close").font_size(11.0).color("$inkFaint"),
                    ]),
            );
        }
        into.add(hd);
        let mut rows = Vec::with_capacity(items.len());
        for (i, it) in items.iter().enumerate() {
            if it.look.head {
                into.add(panel().h(BAR_HEAD_H).no_fade().kids([
                    panel().h(1.0).bg("$edgeSoft").anchor(A {
                        left: px(8.0),
                        right: px(8.0),
                        top: px(4.0),
                        ..A::default()
                    }),
                    label(it.look.label.to_uppercase())
                        .font_size(10.0)
                        .weight(650)
                        .color("$inkFaint")
                        .anchor(A {
                            left: px(12.0),
                            bottom: px(6.0),
                            ..A::default()
                        }),
                ]));
                rows.push(None);
                continue;
            }
            let row = panel().h(item_h(&it.look, w)).radius(6.0).no_fade();
            if i == self.hi {
                row.bg("$control").kids([panel()
                    .w(2.0)
                    .bg("$accent")
                    .radius(1.0)
                    .anchor(A {
                        left: px(0.0),
                        top: px(7.0),
                        bottom: px(7.0),
                        ..A::default()
                    })]);
            }
            let line = hstack().gap(10.0).align(Align::Center).anchor(A {
                left: px(12.0),
                right: px(12.0),
                top: px(0.0),
                bottom: px(0.0),
                ..A::default()
            });
            if self.layer == BarLayer::Choice {
                let mark = if it.look.checked {
                    icon(IC_CHECK, 13.0, "$accent").w(14.0)
                } else {
                    panel().w(14.0)
                };
                let text = vstack()
                    .gap(2.0)
                    .align(Align::Stretch)
                    .fill(1.0)
                    .kids([label(&it.look.label).font_size(13.0)]);
                if !it.look.detail.is_empty() {
                    text.add(
                        label(&it.look.detail)
                            .font_size(11.0)
                            .color(&it.look.detail_color)
                            .wrap(),
                    );
                }
                line.kids([mark, text]);
            } else {
                line.kids([
                    icon(&it.look.glyph, 13.0, "$inkFaint"),
                    label(&it.look.label).font_size(13.0),
                ]);
                if !it.look.detail.is_empty() {
                    line.add(
                        label(&it.look.detail)
                            .font_size(11.0)
                            .mono()
                            .color("$inkFaint")
                            .clips()
                            .fill(1.0),
                    );
                } else {
                    line.add(panel().fill(1.0));
                }
            }
            let click_cb = v.cb(move |v| v.bar_click(i));
            row.add(line);
            row.add(
                glass()
                    .hover_fill("$hover")
                    .anchor(fill())
                    .on_pick(move |_, _, _| click_cb()),
            );
            into.add(row.clone());
            rows.push(Some(row));
        }
        rows
    }

    fn render_chips(&mut self, v: &View) {
        let wt = if self.wt {
            if !self.base.is_empty() {
                format!("{} → new branch", self.base)
            } else {
                "New branch".to_string()
            }
        } else {
            "Same folder".to_string()
        };
        let mut model = if self.model.is_empty() {
            "Default".to_string()
        } else {
            self.model.clone()
        };
        if !self.effort.is_empty() {
            model.push_str(" · ");
            model.push_str(&self.effort);
        }
        let mut specs: Vec<(&str, String, &str, bool)> = vec![
            (
                IC_BOT,
                provider_name(&self.provider).to_string(),
                "agent",
                !self.provider.is_empty() && self.provider != "claude",
            ),
            (
                IC_BRAIN,
                model,
                "model",
                !self.model.is_empty() || !self.effort.is_empty(),
            ),
            (
                IC_HAND,
                MODE_LABELS[index_of(&MODES, &self.mode)].to_string(),
                "mode",
                self.mode != "default",
            ),
            (IC_BRANCH, wt, "worktree", self.wt),
        ];
        if self.host_names.len() > 1 || self.acc_names.len() > 1 {
            let mut host = if self.on.is_empty() {
                HERE_TITLE.to_string()
            } else {
                self.on.clone()
            };
            if self.acc_names.len() > 1 && self.acc_pick > 0 && self.acc_pick < self.acc_names.len()
            {
                host.push_str(" · ");
                host.push_str(&self.acc_names[self.acc_pick]);
            }
            specs.push((IC_SERVER, host, "host", !self.on.is_empty()));
        }
        specs.push((
            IC_TARGET,
            goal_chip_text(&self.goal),
            "goal",
            !self.goal.is_empty(),
        ));
        let key = format!("{specs:?}");
        if key == self.chip_key {
            return;
        }
        self.chip_key = key;
        self.chips.clear();
        self.chip_x.clear();
        let mut x = 12.0;
        for (glyph, text, ckey, set) in specs {
            self.chip_x.insert(ckey.to_string(), x);
            x += chip_w(&text) + 6.0;
            let k_str = ckey.to_string();
            let cb = v.cb(move |v| {
                if k_str == "goal" {
                    v.bar_edit("goal");
                } else {
                    v.bar_open_chip(&k_str);
                }
            });
            self.chips.add(bar_chip(glyph, &text, set, 22.0, cb));
        }
    }

    pub fn height(&self) -> f64 {
        let mut h = top_h(self.rows_n);
        if self.layer == BarLayer::Base {
            h += list_h(&self.items, BAR_W - 12.0);
        }
        if self.err_shown {
            h += BAR_ERR_H;
        }
        h + BAR_FOOT_H
    }

    pub fn size(&self) {
        let h = self.height();
        self.list.anchor(A {
            left: px(6.0),
            right: px(6.0),
            top: px(top_h(self.rows_n) + 2.0),
            ..A::default()
        });
        self.foot.anchor(A {
            left: px(1.0),
            right: px(1.0),
            top: px(h - BAR_FOOT_H - 1.0),
            ..A::default()
        });
        let mut kids = vec![self.top.clone(), self.list.clone(), self.foot.clone()];
        if self.err_shown {
            kids.push(self.err_l.anchor(A {
                left: px(16.0),
                right: px(16.0),
                top: px(h - BAR_FOOT_H - BAR_ERR_H + 2.0),
                ..A::default()
            }));
        }
        self.d.set_kids(kids);
        self.d.card_size(BAR_W, h).anchor(A {
            left: px(0.0),
            right: px(0.0),
            top: px(-self.body_h),
            bottom: px(-(2.0 * BAR_TOP + h)),
            ..A::default()
        });
        if self.layer == BarLayer::Base {
            self.wrap.set_kids([self.d.clone()]);
            return;
        }
        let left = (self.body_w - BAR_W) / 2.0 + menu_x(self.chip_x.get(&self.menu_at).copied());
        let (top, mh) = menu_spot(
            list_h(&self.items, BAR_MENU_W - 8.0) + 4.0,
            self.body_h,
            h,
        );
        self.menu.card_size(BAR_MENU_W, mh).anchor(A {
            left: px(left),
            top: px(top),
            right: px(self.body_w - left - BAR_MENU_W),
            bottom: px(self.body_h - top - mh),
            ..A::default()
        });
        self.wrap.set_kids([self.d.clone(), self.menu.clone()]);
    }

    fn pick_effort(&mut self) {
        self.efforts = provider_efforts(&self.provider, &self.model);
        if self
            .efforts
            .as_ref()
            .is_none_or(|es| !es.iter().any(|e| e == &self.effort))
        {
            self.effort.clear();
        }
    }

    fn pick_model(&mut self, hub: &Hub) {
        let on = if self.on == CLOUD_HOST { "" } else { &self.on };
        self.models = hub_models_on(hub, on, &self.provider);
        if !self.model.is_empty() && !self.models.iter().any(|m| m == &self.model) {
            self.models.push(self.model.clone());
        }
        self.pick_effort();
    }

    fn fill_accounts(&mut self, hub: &Hub) {
        self.account.clear();
        self.acc_pick = 0;
        let mut names = vec!["Default".to_string()];
        if self.on == CLOUD_HOST || self.on.is_empty() {
            for a in &self.set.accounts {
                names.push(a.name.clone());
            }
        } else if let Some(h) = self.set.hosts.iter().find(|h| h.name == self.on) {
            for a in &h.accounts {
                names.push(a.name.clone());
            }
        }
        let mut labels = names.clone();
        if self.on != CLOUD_HOST {
            let prov = if self.provider.is_empty() {
                "claude"
            } else {
                &self.provider
            };
            let rooms = hub_account_rooms(hub, &self.on, prov);
            for (i, r) in rooms.iter().enumerate() {
                if i < labels.len() && r.room >= 0.0 {
                    labels[i].push_str(&format!(" · {:.0}% used", 100.0 - r.room));
                }
            }
            if let Some(best) = best_room(&rooms) {
                if best.room >= 0.0 {
                    let want = account_label(&best.name);
                    self.acc_pick = names.iter().position(|n| n == want).unwrap_or(0);
                    self.account = best.name;
                }
            }
        }
        self.acc_names = names;
        self.acc_labels = labels;
    }

    fn fill_agents(&mut self, hub: &Hub, agents: Vec<String>) {
        self.agents = agents;
        self.agent_note.clear();
        if self.agents.is_empty() {
            let where_ = if self.on == CLOUD_HOST { "" } else { &self.on };
            self.agent_note = format!(
                "No coding agent is installed on {}",
                hub.hosts().host_label(where_)
            );
            return;
        }
        if !self.agents.iter().any(|p| p == &self.provider) {
            self.provider = self.agents[0].clone();
            self.model.clear();
            self.pick_model(hub);
        }
    }
}

impl View {
    /// Port of Go `(v *View) openNew()`.
    pub fn open_new(&mut self) {
        let set = self.hub.settings();
        let here = self
            .hooks
            .focus
            .as_ref()
            .and_then(|h| h.focus_agent(self))
            .and_then(|a| {
                let m = a.snapshot().meta;
                if m.host.is_empty() {
                    Some(session_folder(&m))
                } else {
                    None
                }
            })
            .unwrap_or_default();
        let recent = recent_folders(&self.hub, &here);
        let folder = recent
            .first()
            .cloned()
            .unwrap_or_else(home_dir);
        let mode = if set.mode.is_empty() {
            "default".to_string()
        } else {
            set.mode.clone()
        };
        let (host_names, host_labels) = new_session_hosts(&self.hub);

        let prompt = textarea("")
            .placeholder("What should it do? The first line names the session")
            .rows(1)
            .enter_sends()
            .font_size(14.0);
        {
            let me_in = self.weak();
            prompt.on_input(move |s| {
                if let Some(v) = me_in.upgrade() {
                    v.borrow_mut().bar_typed(s);
                }
            });
            let me_sub = self.weak();
            prompt.on_submit(move |_| {
                if let Some(v) = me_sub.upgrade() {
                    v.borrow_mut().bar_enter();
                }
            });
            let me_nav = self.weak();
            prompt.on_nav(move |d| {
                if let Some(v) = me_nav.upgrade() {
                    v.borrow_mut().bar_nav(d);
                }
            });
            prompt.on_dismiss(self.cb(|v| v.bar_back()));
        }
        let err_l = label("").font_size(12.0).color("$stFail").single_line();
        let start_btn = button("Start")
            .primary()
            .w(92.0)
            .tip("Enter starts. Shift+Enter adds a line to the prompt")
            .on_click(self.cb(|v| v.bar_start()));
        let top = panel().anchor(A {
            left: px(0.0),
            right: px(0.0),
            top: px(0.0),
            ..A::default()
        });
        let list = vstack()
            .gap(0.0)
            .align(Align::Stretch)
            .no_fade()
            .anchor(A {
                left: px(6.0),
                right: px(6.0),
                top: px(0.0),
                ..A::default()
            });
        let chips = hstack().gap(6.0).align(Align::Center);
        let foot = panel().h(BAR_FOOT_H).bg("$panelAlt").kids([
            chips.anchor(A {
                left: px(12.0),
                center_y: px(0.0),
                ..A::default()
            }),
            start_btn.anchor(A {
                right: px(10.0),
                center_y: px(0.0),
                ..A::default()
            }),
        ]);
        let divider = panel().h(1.0).bg("$edgeSoft").anchor(A {
            left: px(0.0),
            right: px(0.0),
            bottom: px(0.0),
            ..A::default()
        });
        let (menu, menu_list, menu_scroll) = NewBar::make_menu(self);
        let d = dialog("");
        let wrap = panel().anchor(fill()).kids([d.clone()]);

        let mut bar = NewBar {
            model: set.model.clone(),
            effort: set.effort.clone(),
            mode,
            provider: set.provider.clone(),
            set,
            d: d.clone(),
            wrap: wrap.clone(),
            top,
            divider,
            list,
            foot,
            chips,
            err_l,
            start_btn,
            prompt: prompt.clone(),
            field: None,
            menu,
            menu_list,
            menu_scroll,
            top_key: String::new(),
            list_key: String::new(),
            menu_key: String::new(),
            chip_key: String::new(),
            menu_at: String::new(),
            chip_x: HashMap::new(),
            on: String::new(),
            account: String::new(),
            base: String::new(),
            goal: String::new(),
            folder: folder.clone(),
            wt: false,
            starting: false,
            force_folders: false,
            err_shown: false,
            recent,
            host_names,
            host_labels,
            agents: Vec::new(),
            agent_note: String::new(),
            models: Vec::new(),
            efforts: None,
            acc_names: Vec::new(),
            acc_labels: Vec::new(),
            acc_pick: 0,
            base_vals: Vec::new(),
            base_labels: Vec::new(),
            layer: BarLayer::Base,
            last_head: String::new(),
            choice: String::new(),
            editing: String::new(),
            items: Vec::new(),
            rows: Vec::new(),
            hi: 0,
            rows_n: 1,
            body_h: self.bar_body_h,
            body_w: self.bar_body_w,
            bases_gen: Arc::new(AtomicU64::new(0)),
        };

        let bins: HashMap<String, String> = self
            .hub
            .bins
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        bar.pick_model(&self.hub);
        bar.fill_agents(&self.hub, agents_here(&bins));
        bar.fill_accounts(&self.hub);
        bar.render(self);

        let b_rc = self.bar.set(bar);
        self.bar_load_bases(&expand_home(folder.trim()));

        if self.bar_body_h > 0.0 || self.body.is_none() {
            b_rc.borrow().size();
            self.show_dialog(wrap.clone());
            self.blur_behind(&wrap);
            d.on_dismiss(self.cb(|v| v.bar_dismiss()));
            prompt.focus();
        }
        if let Some(body) = self.body.clone() {
            let need_show = self.bar_body_h <= 0.0;
            let b_weak = Rc::downgrade(&b_rc);
            let me = self.weak();
            let wrap_c = wrap.clone();
            let d_c = d.clone();
            let prompt_c = prompt.clone();
            body.bounds(move |_, _, w, h| {
                let Some(v_rc) = me.upgrade() else { return };
                let mut v = v_rc.borrow_mut();
                v.bar_body_w = w;
                v.bar_body_h = h;
                let Some(b) = b_weak.upgrade() else { return };
                if !v.bar.ptr_eq(&b) {
                    return;
                }
                if need_show {
                    {
                        let mut bm = b.borrow_mut();
                        bm.body_w = w;
                        bm.body_h = h;
                        bm.size();
                    }
                    v.show_dialog(wrap_c.clone());
                    v.blur_behind(&wrap_c);
                    d_c.on_dismiss(v.cb(|v| v.bar_dismiss()));
                    prompt_c.focus();
                } else if v.bar_open() {
                    let mut bm = b.borrow_mut();
                    if w != bm.body_w || h != bm.body_h {
                        bm.body_w = w;
                        bm.body_h = h;
                        bm.size();
                    }
                }
            });
        }
    }

    pub fn bar_open(&self) -> bool {
        let Some(b) = self.bar.get::<NewBar>() else {
            return false;
        };
        let open = self.dialog.as_ref() == Some(&b.borrow().wrap);
        open
    }

    pub fn bar_refit(&mut self) {
        let Some(body) = self.body.clone() else {
            return;
        };
        let me = self.weak();
        body.bounds(move |_, _, w, h| {
            let Some(v_rc) = me.upgrade() else { return };
            let mut v = v_rc.borrow_mut();
            v.bar_body_w = w;
            v.bar_body_h = h;
            if v.bar_open() {
                if let Some(b) = v.bar.get::<NewBar>() {
                    let mut bm = b.borrow_mut();
                    bm.body_w = w;
                    bm.body_h = h;
                    bm.size();
                }
            }
        });
    }

    fn bar_dismiss(&mut self) {
        let is_base = self
            .bar
            .get::<NewBar>()
            .is_some_and(|b| b.borrow().layer == BarLayer::Base);
        if !is_base {
            self.bar_close_menu();
            return;
        }
        self.close_dialog();
    }

    fn bar_typed(&mut self, s: &str) {
        if let Some(b) = self.bar.get::<NewBar>() {
            let mut bm = b.borrow_mut();
            if !s.trim().is_empty() {
                bm.force_folders = false;
            }
            if bm.err_shown && !bm.starting {
                bm.err_shown = false;
                bm.err_l.set_text("");
            }
            bm.render(self);
        }
    }

    fn bar_nav(&mut self, d: i32) {
        let Some(b) = self.bar.get::<NewBar>() else {
            return;
        };
        let choose_folder_val = {
            let mut bm = b.borrow_mut();
            let n = bm.items.len();
            if n == 0 {
                return;
            }
            bm.hi = ((bm.hi as isize + d as isize).rem_euclid(n as isize)) as usize;
            if bm.items[bm.hi].look.head {
                bm.hi = ((bm.hi as isize + d as isize).rem_euclid(n as isize)) as usize;
            }
            if bm.items[bm.hi].look.folder {
                Some(bm.items[bm.hi].look.value.clone())
            } else {
                bm.render(self);
                None
            }
        };
        if let Some(val) = choose_folder_val {
            self.bar_choose_folder(&val);
        }
        let bm = b.borrow();
        if let Some(Some(row)) = bm.rows.get(bm.hi) {
            row.reveal();
        }
    }

    fn bar_click(&mut self, i: usize) {
        let Some(b) = self.bar.get::<NewBar>() else {
            return;
        };
        let action = {
            let mut bm = b.borrow_mut();
            if i >= bm.items.len() || bm.items[i].look.head {
                return;
            }
            bm.hi = i;
            if bm.items[i].look.folder {
                Err(bm.items[i].look.value.clone())
            } else {
                Ok(bm.items[i].run.clone())
            }
        };
        match action {
            Err(folder) => {
                self.bar_choose_folder(&folder);
                b.borrow().prompt.focus();
            }
            Ok(Some(f)) => f(self),
            Ok(None) => {}
        }
    }

    fn bar_enter(&mut self) {
        let Some(b) = self.bar.get::<NewBar>() else {
            return;
        };
        let run = {
            let bm = b.borrow();
            if bm.layer == BarLayer::Base && !bm.show_folders() {
                None
            } else if bm.hi < bm.items.len() && !bm.items[bm.hi].look.head {
                bm.items[bm.hi].run.clone()
            } else {
                return;
            }
        };
        if let Some(f) = run {
            f(self);
        } else {
            self.bar_start();
        }
    }

    fn bar_back(&mut self) {
        let Some(b) = self.bar.get::<NewBar>() else {
            return;
        };
        let (layer, editing_nonempty, force_and_text) = {
            let bm = b.borrow();
            (
                bm.layer,
                !bm.editing.is_empty(),
                bm.force_folders && !bm.prompt_empty(),
            )
        };
        if layer == BarLayer::Choice {
            self.bar_close_menu();
        } else if editing_nonempty {
            self.bar_stop_edit();
        } else if force_and_text {
            let mut bm = b.borrow_mut();
            bm.force_folders = false;
            bm.render(self);
        } else {
            self.close_dialog();
        }
    }

    fn bar_toggle_folders(&mut self) {
        let editing = self
            .bar
            .get::<NewBar>()
            .is_some_and(|b| !b.borrow().editing.is_empty());
        if editing {
            self.bar_stop_edit();
        }
        if let Some(b) = self.bar.get::<NewBar>() {
            let mut bm = b.borrow_mut();
            bm.layer = BarLayer::Base;
            bm.force_folders = !bm.force_folders || bm.prompt_empty();
            bm.render(self);
            bm.prompt.focus();
        }
    }

    fn bar_open_chip(&mut self, key: &str) {
        let editing = self
            .bar
            .get::<NewBar>()
            .is_some_and(|b| !b.borrow().editing.is_empty());
        if editing {
            self.bar_stop_edit();
        }
        let Some(b) = self.bar.get::<NewBar>() else {
            return;
        };
        let same = {
            let bm = b.borrow();
            bm.layer == BarLayer::Choice && bm.choice == key
        };
        if same {
            self.bar_close_menu();
            return;
        }
        {
            let mut bm = b.borrow_mut();
            let prev = bm.choice.clone();
            bm.choice = key.to_string();
            let items = bm.choice_items(self);
            if items.is_empty() {
                bm.choice = prev;
                return;
            }
            if key != bm.menu_at {
                bm.new_menu(self);
                bm.menu_at = key.to_string();
            }
            bm.layer = BarLayer::Choice;
            bm.hi = items.iter().position(|it| it.look.checked).unwrap_or(0);
            bm.render(self);
            if let Some(Some(row)) = bm.rows.get(bm.hi) {
                row.reveal();
            }
            bm.prompt.focus();
        }
    }

    fn bar_close_menu(&mut self) {
        if let Some(b) = self.bar.get::<NewBar>() {
            let mut bm = b.borrow_mut();
            bm.layer = BarLayer::Base;
            bm.render(self);
            bm.prompt.focus();
        }
    }

    fn bar_edit(&mut self, kind: &str) {
        let Some(b) = self.bar.get::<NewBar>() else {
            return;
        };
        let (val, ph) = {
            let bm = b.borrow();
            if kind == "path" {
                let fp = bm.folder_path(&bm.folder);
                (
                    String::new(),
                    if fp.is_empty() {
                        "/path/to/repo".to_string()
                    } else {
                        fp
                    },
                )
            } else {
                (
                    bm.goal.clone(),
                    "Goal: groups sessions working toward one thing".to_string(),
                )
            }
        };
        let field = text_field(val)
            .placeholder(ph)
            .nav_keys(true)
            .font_size(14.0);
        if kind == "path" {
            field.mono();
        }
        field.on_input(|_| {});
        field.on_dismiss(self.cb(|v| v.bar_back()));
        let me = self.weak();
        field.on_submit(move |s| {
            let Some(v_rc) = me.upgrade() else { return };
            let mut v = v_rc.borrow_mut();
            let is_goal = v
                .bar
                .get::<NewBar>()
                .is_some_and(|b| b.borrow().editing == "goal");
            if is_goal {
                if let Some(b) = v.bar.get::<NewBar>() {
                    b.borrow_mut().goal = s.trim().to_string();
                }
                v.bar_stop_edit();
            } else {
                v.bar_stop_edit();
                v.bar_choose_folder(s.trim());
            }
        });
        {
            let mut bm = b.borrow_mut();
            bm.layer = BarLayer::Base;
            bm.editing = kind.to_string();
            bm.field = Some(field.clone());
            bm.render(self);
        }
        field.focus();
    }

    fn bar_stop_edit(&mut self) {
        if let Some(b) = self.bar.get::<NewBar>() {
            let mut bm = b.borrow_mut();
            bm.editing.clear();
            bm.field = None;
            bm.render(self);
            bm.prompt.focus();
        }
    }

    fn bar_browse(&mut self) {
        let Some(pv) = self.pinned() else { return };
        std::thread::spawn(move || {
            let Ok(dir) = sb_platform::choose_folder("Choose a folder") else {
                return;
            };
            if dir.is_empty() {
                return;
            }
            pv.update(move |v| {
                let mut v = v.borrow_mut();
                if v.bar_open() {
                    v.bar_choose_folder(&dir);
                    if let Some(b) = v.bar.get::<NewBar>() {
                        b.borrow().prompt.focus();
                    }
                }
            });
        });
    }

    fn bar_choose_folder(&mut self, s: &str) {
        let Some(b) = self.bar.get::<NewBar>() else {
            return;
        };
        let (on, dir) = {
            let mut bm = b.borrow_mut();
            bm.folder = s.to_string();
            let dir = if bm.on.is_empty() {
                expand_home(s.trim())
            } else if bm.on == CLOUD_HOST {
                String::new()
            } else {
                s.trim().to_string()
            };
            (bm.on.clone(), dir)
        };
        if on != CLOUD_HOST {
            self.bar_load_bases(&dir);
        }
        b.borrow_mut().render(self);
    }

    fn bar_set_provider(&mut self, p: &str) {
        if let Some(b) = self.bar.get::<NewBar>() {
            let mut bm = b.borrow_mut();
            if bm.provider != p {
                bm.model.clear();
            }
            bm.provider = p.to_string();
            bm.pick_model(&self.hub);
            bm.fill_accounts(&self.hub);
            bm.render(self);
        }
    }

    fn bar_set_model(&mut self, m: &str) {
        if let Some(b) = self.bar.get::<NewBar>() {
            let mut bm = b.borrow_mut();
            bm.model = m.to_string();
            bm.pick_effort();
            bm.render(self);
        }
    }

    fn bar_set_effort(&mut self, e: &str) {
        if let Some(b) = self.bar.get::<NewBar>() {
            let mut bm = b.borrow_mut();
            bm.effort = e.to_string();
            bm.render(self);
        }
    }

    fn bar_set_mode(&mut self, m: &str) {
        if let Some(b) = self.bar.get::<NewBar>() {
            let mut bm = b.borrow_mut();
            bm.mode = m.to_string();
            bm.render(self);
        }
    }

    fn bar_set_wt(&mut self, wt: bool) {
        if let Some(b) = self.bar.get::<NewBar>() {
            let mut bm = b.borrow_mut();
            bm.wt = wt;
            bm.render(self);
        }
    }

    fn bar_set_base(&mut self, base: &str) {
        if let Some(b) = self.bar.get::<NewBar>() {
            let mut bm = b.borrow_mut();
            bm.base = base.to_string();
            bm.render(self);
        }
    }

    fn bar_set_account(&mut self, i: usize) {
        if let Some(b) = self.bar.get::<NewBar>() {
            let mut bm = b.borrow_mut();
            bm.acc_pick = i;
            bm.account = if i > 0 && i < bm.acc_names.len() {
                bm.acc_names[i].clone()
            } else {
                String::new()
            };
            bm.render(self);
        }
    }

    fn bar_set_host(&mut self, name: &str) {
        let Some(b) = self.bar.get::<NewBar>() else {
            return;
        };
        let first_folder = {
            let mut bm = b.borrow_mut();
            bm.on = name.to_string();
            bm.fill_accounts(&self.hub);
            bm.pick_model(&self.hub);
            if name.is_empty() || name == CLOUD_HOST {
                let bins: HashMap<String, String> = self
                    .hub
                    .bins
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                bm.fill_agents(&self.hub, agents_here(&bins));
            } else {
                bm.fill_agents(
                    &self.hub,
                    PROVIDERS.iter().map(|s| s.to_string()).collect(),
                );
            }
            bm.recent = if name.is_empty() {
                recent_folders(&self.hub, "")
            } else {
                recent_folders_on(&self.hub, name)
            };
            bm.folder = bm.recent.first().cloned().unwrap_or_default();
            bm.folder.clone()
        };
        self.bar_choose_folder(&first_folder);
    }

    fn bar_load_bases(&mut self, dir: &str) {
        let Some(b) = self.bar.get::<NewBar>() else {
            return;
        };
        let (n, gen, on) = {
            let mut bm = b.borrow_mut();
            let gen = bm.bases_gen.clone();
            let n = gen.fetch_add(1, Ordering::Relaxed) + 1;
            bm.base.clear();
            bm.base_vals.clear();
            bm.base_labels.clear();
            (n, gen, bm.on.clone())
        };
        if on == CLOUD_HOST || dir.is_empty() || !on.is_empty() {
            return;
        }
        let Some(pv) = self.pinned() else { return };
        let dir = dir.to_string();
        std::thread::spawn(move || {
            let ops = sb_repo::Direct::default();
            let Ok(r) = ops.bases(&dir) else { return };
            pv.update(move |v| {
                let v = v.borrow();
                if gen.load(Ordering::Relaxed) != n || !v.bar_open() {
                    return;
                }
                if let Some(b) = v.bar.get::<NewBar>() {
                    let mut bm = b.borrow_mut();
                    let first = if r.default.is_empty() {
                        "HEAD (default)".to_string()
                    } else {
                        format!("{} (default)", r.default)
                    };
                    let mut vals = vec![String::new()];
                    vals.extend(r.local);
                    vals.extend(r.remote);
                    let mut labels = vec![first];
                    labels.extend(vals[1..].iter().cloned());
                    bm.base_vals = vals;
                    bm.base_labels = labels;
                    bm.render(&v);
                }
            });
        });
    }

    fn bar_start(&mut self) {
        let Some(b) = self.bar.get::<NewBar>() else {
            return;
        };
        let (folder, prompt_text, provider, model, effort, mode, goal, on, account) = {
            let mut bm = b.borrow_mut();
            bm.err_shown = true;
            bm.size();
            if bm.starting {
                return;
            }
            let folder = bm.folder.trim().to_string();
            let prompt_text = value_of(&bm.prompt);
            if folder.is_empty() {
                bm.err_l.set_text("Choose a folder first.");
                return;
            }
            bm.starting = true;
            (
                folder,
                prompt_text,
                bm.provider.clone(),
                bm.model.clone(),
                bm.effort.clone(),
                bm.mode.clone(),
                bm.goal.clone(),
                bm.on.clone(),
                bm.account.clone(),
            )
        };
        let cwd = if on.is_empty() {
            expand_home(&folder)
        } else {
            folder
        };
        let title = prompt_text
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        let title = if title.is_empty() {
            go_base(&cwd)
        } else {
            crate::view::clip(&title, 48)
        };
        let meta = Meta {
            id: sb_core::agent::new_id(),
            title,
            cwd,
            host: if on == CLOUD_HOST { String::new() } else { on },
            account,
            provider: if provider.is_empty() {
                "claude".into()
            } else {
                provider
            },
            model,
            effort,
            mode,
            goal,
            prompt: prompt_text.clone(),
            created: sb_core::time::GoTime::now(),
            ..Default::default()
        };
        let agent = sb_core::Agent::new(Arc::downgrade(&self.hub), meta);
        {
            let mut inner = self.hub.mu.lock();
            inner.agents.push(agent.clone());
        }
        self.hub.save();
        self.close_dialog();
        self.add_tile(&agent);
        self.layout_wall();
        self.select_agent(&agent);
        self.open_focus_agent(&agent);
        if !prompt_text.trim().is_empty() {
            let a_send = agent.clone();
            std::thread::spawn(move || {
                a_send.send_from(&prompt_text, "");
            });
        }
    }

    /// Port of Go `(v *View) blurBehind(keep *caution.Node)`.
    pub fn blur_behind(&mut self, keep: &Node) {
        self.unblur();
        let Some(body) = self.body.clone() else {
            return;
        };
        for k in body.children() {
            if k != *keep && k.prop("effect").is_null() {
                k.effect(FX::new(BLUR_FRAG));
                self.blurred.push(k);
            }
        }
    }

    /// Port of Go `(v *View) unblur()`.
    pub fn unblur(&mut self) {
        for k in self.blurred.drain(..) {
            k.clear_effect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_prompt_rows() {
        let long: String = std::iter::repeat('\0').take(81).collect();
        let cases: [(&str, i64, usize); 5] = [
            ("", 40, 1),
            ("short", 40, 1),
            ("a\nb\nc", 40, 3),
            (&long, 40, 3),
            ("x\n\n\n\n\n\n\n\n\n\n\n", 40, BAR_MAX_ROW),
        ];
        for (text, cols, want) in cases {
            assert_eq!(prompt_rows(text, cols), want, "promptRows({text:?}, {cols})");
        }
    }

    #[test]
    fn menu_goes_below_unless_above_has_more_room() {
        assert_eq!(menu_spot(200.0, 800.0, 100.0), (202.0, 200.0));
        // below: 300-(96+100+6)-8 = 90; above: 82 -> below still wins (90 >= 82)
        assert_eq!(menu_spot(200.0, 300.0, 100.0), (202.0, 90.0));
        // below: 280-202-8 = 70 < above 82 -> above
        assert_eq!(menu_spot(200.0, 280.0, 100.0), (8.0, 82.0));
    }

    #[test]
    fn goal_chip_cuts_long_goals() {
        assert_eq!(goal_chip_text(""), "Goal");
        assert_eq!(
            goal_chip_text(&"g".repeat(25)),
            format!("{}…", "g".repeat(23))
        );
    }

    #[test]
    fn open_new_builds_bar_dialog_and_blurs_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new(Default::default(), dir.path().join("s.json").to_str().unwrap());
        let vref = View::new(None, hub, false);
        let mut v = vref.borrow_mut();
        let sibling = panel();
        let body = panel().kids([sibling.clone()]);
        v.body = Some(body);
        v.bar_body_w = 1280.0;
        v.bar_body_h = 800.0;

        v.open_new();
        assert!(v.bar_open());
        assert!(!sibling.prop("effect").is_null(), "sibling should be blurred");
        v.unblur();
        assert!(sibling.prop("effect").is_null(), "sibling should be unblurred");
    }

    #[test]
    fn newbar_other_folder_browse_and_choice_clicks_do_not_reborrow_view() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new(Default::default(), dir.path().join("s.json").to_str().unwrap());
        let vref = View::new(None, hub, false);
        {
            let mut v = vref.borrow_mut();
            v.body = Some(panel());
            v.bar_body_w = 1280.0;
            v.bar_body_h = 800.0;
            v.open_new();
        }

        // Click "Other folder…" through the exact v.cb(|v| v.bar_click(idx)) event path.
        let (other_idx, browse_idx) = {
            let v = vref.borrow();
            let b = v.bar.get::<NewBar>().expect("NewBar open");
            let bm = b.borrow();
            let oi = bm.items.iter().position(|it| it.look.label == "Other folder…").expect("Other folder… item");
            let bi = bm.items.iter().position(|it| it.look.label == "Browse…");
            (oi, bi)
        };
        let click_other = vref.borrow().cb(move |v| v.bar_click(other_idx));
        click_other();
        {
            let v = vref.borrow();
            let b = v.bar.get::<NewBar>().unwrap();
            assert_eq!(b.borrow().editing, "path", "Other folder… should open path editor");
        }

        // Exit path editor and test Browse… on macOS (pinned() is None in detached test, so no dialog spawned).
        let stop_edit = vref.borrow().cb(|v| v.bar_back());
        stop_edit();
        if let Some(bi) = browse_idx {
            let click_browse = vref.borrow().cb(move |v| v.bar_click(bi));
            click_browse();
        }

        // Open a choice menu (worktree) and click an option + press Enter via v.cb without panicking.
        let open_wt = vref.borrow().cb(|v| v.bar_open_chip("worktree"));
        open_wt();
        let click_wt = vref.borrow().cb(|v| v.bar_click(1));
        click_wt();
        {
            let v = vref.borrow();
            let b = v.bar.get::<NewBar>().unwrap();
            assert!(b.borrow().wt, "clicking New worktree item should enable worktree mode");
            assert_eq!(b.borrow().layer, BarLayer::Base, "choice click should close menu");
        }

        // Open mode menu and press Enter via bar_enter.
        let open_mode = vref.borrow().cb(|v| v.bar_open_chip("mode"));
        open_mode();
        let press_enter = vref.borrow().cb(|v| v.bar_enter());
        press_enter();
        {
            let v = vref.borrow();
            let b = v.bar.get::<NewBar>().unwrap();
            assert_eq!(b.borrow().layer, BarLayer::Base);
        }
    }
}
