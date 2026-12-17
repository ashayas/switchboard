//! Port of ui_render.go: renders validated `sb_uiscript::Node` trees into `caution::Node`
//! subtrees, binds data & actions, enforces the 2000-node cap, and provides `sb.*` built-in
//! components (`sb.tile`, `sb.stateDot`, `sb.sprite`, `sb.activity`, `sb.inbox`, `sb.limits`,
//! `sb.goals`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use caution::wire::Type as WireType;
use caution::{
    button, glass, grid, hstack, image, label, panel, progress, px, rich_text, scroll, vstack,
    Align, GridCol, Node, Session, Span, A,
};
use parking_lot::Mutex;
use sb_core::sprite::{sprite_frame, sprite_named, sprite_pool};
use sb_core::time::{clock, GoTime};
use sb_core::ui_data::ui_resets;
use sb_core::usage::{
    limit_bar, limit_color, limit_keys, limit_name, limit_pct, LIMIT_BAR_W, LIMIT_LABEL_GAP,
};
use sb_core::{state_word, Agent, Hub, Settings, Snapshot, State};
use sb_uiscript::{self as uiscript, Action, Scope};
use serde_json::{Map, Value};

use crate::icons::{state_icon, state_token, thinking, Glint, StateMark};
use crate::look::theme_tokens_for;
use crate::markdown::{preview_text, span_text};
use crate::measure::kbd;
use crate::rail::status_spans;
use crate::view::{fill, grid_cols, hub_limits, set_kid, View, MOD_LABEL, SHIFT_LABEL};

pub const UI_MAX_NODES: usize = 2000;
pub const UI_TABLE_WEIGHT: f64 = 120.0;
pub const SCRIPT_SLOT_TYPE: &str = "script.slot";

pub const BUSY_FRAME: Duration = Duration::from_millis(125);
pub const BUSY_HIDDEN: Duration = Duration::from_secs(1);
pub const BUSY_W: f64 = 96.0;
pub const BUSY_H: f64 = 20.0;
pub const BUSY_PAD: f64 = 8.0;

/// Port of Go `uiActor` (ui_render.go).
pub trait UiActor {
    fn ui_open_session(&self, a: &Arc<Agent>);
    fn ui_new_session(&self);
    fn ui_focus_input(&self);
    fn ui_open_palette(&self);
    fn ui_next_waiting(&self);
    fn ui_show_wall(&self);
    fn ui_open_settings(&self);
    fn ui_answer(&self, a: &Arc<Agent>, allow: bool, always: bool);
    fn ui_interrupt(&self, a: &Arc<Agent>);
    fn ui_filter_goal(&self, goal: &str);
    fn ui_clear_filter(&self);
    fn ui_stop_session(&self, a: &Arc<Agent>);
    fn ui_remove_session(&self, a: &Arc<Agent>);
    fn ui_mark_goal_done(&self, goal: &str);
    fn ui_open_archive(&self);
    fn ui_run_command(&self, name: &str);
}

/// Port of Go `uiDo(act, h, a)` (ui_render.go).
pub fn ui_do(act: &dyn UiActor, h: &Arc<Hub>, a: &Action) {
    let find_agent = || {
        h.agents()
            .into_iter()
            .find(|x| x.meta().id == a.session)
    };
    if uiscript::ACTIONS.get(a.action.as_str()).copied() == Some(uiscript::ARG_SESSION) {
        if let Some(x) = find_agent() {
            ui_do_session(act, &x, &a.action);
        }
        return;
    }
    match a.action.as_str() {
        "new_session" => act.ui_new_session(),
        "focus_input" => act.ui_focus_input(),
        "open_palette" => act.ui_open_palette(),
        "next_waiting" => act.ui_next_waiting(),
        "show_board" => act.ui_show_wall(),
        "open_settings" => act.ui_open_settings(),
        "filter_goal" => act.ui_filter_goal(&a.goal),
        "clear_filter" => act.ui_clear_filter(),
        "mark_goal_done" => act.ui_mark_goal_done(&a.goal),
        "open_archive" => act.ui_open_archive(),
        "run_command" => act.ui_run_command(&a.command),
        _ => {}
    }
}

/// Port of Go `uiDoSession(act, x, action)` (ui_render.go).
pub fn ui_do_session(act: &dyn UiActor, x: &Arc<Agent>, action: &str) {
    match action {
        "open_session" => act.ui_open_session(x),
        "allow" => act.ui_answer(x, true, false),
        "deny" => act.ui_answer(x, false, false),
        "always" => act.ui_answer(x, true, true),
        "interrupt" => act.ui_interrupt(x),
        "stop_session" => act.ui_stop_session(x),
        "remove_session" => act.ui_remove_session(x),
        _ => {}
    }
}

/// Port of Go `hints(hs)` (wall.go).
pub fn hints(hs: &[(&str, &str)]) -> Node {
    let row = hstack().gap(12.0).align(Align::Center);
    for (k, desc) in hs {
        row.add(
            hstack()
                .gap(5.0)
                .align(Align::Center)
                .kids([kbd(k), label(*desc).font_size(11.0).color("$inkFaint")]),
        );
    }
    row
}

/// Port of Go `limitMeter(label, window, used, resets)` (usage.go).
pub fn limit_meter(lbl: &str, window: &str, used: f64, resets: GoTime) -> Node {
    let bar = panel().w(LIMIT_BAR_W).h(5.0).radius(2.5).bg("$edgeSoft");
    let fill_bar = panel().h(5.0).radius(2.5).anchor(A {
        left: px(0.0),
        center_y: px(0.0),
        ..A::default()
    });
    let pct = label("").font_size(11.0).mono();
    let row = hstack()
        .gap(LIMIT_LABEL_GAP)
        .align(Align::Center)
        .kids([
            label(lbl).font_size(12.0).color("$inkFaint"),
            bar.clone(),
            pct.clone(),
        ]);
    let now = clock::now();
    let reset_txt = if resets.is_zero() {
        String::new()
    } else {
        format!(
            "resets {}",
            ui_resets(Some(resets.0.with_timezone(&chrono::Utc)), now.0.with_timezone(&chrono::Utc))
        )
    };
    let (frac, tip) = limit_bar(window, used, &reset_txt);
    let color = limit_color(used);
    row.tip(&tip);
    bar.tip(&tip);
    let w = LIMIT_BAR_W * frac;
    set_kid(&bar, &fill_bar, w > 0.0);
    fill_bar.w(((w * 2.0).round() / 2.0).max(2.5)).bg(color);
    pct.set_text(limit_pct(used)).set_color(color);
    row
}

// ---------------------------------------------------------------- busy sprite helpers

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusyPick {
    pub turn: GoTime,
    pub name: String,
    pub still: bool,
}

static BUSY_PICKS: OnceLock<Mutex<HashMap<u64, BusyPick>>> = OnceLock::new();
static RNG_SEED: AtomicU64 = AtomicU64::new(0x9e37_79b9_7f4a_7c15);

fn next_rand(n: usize) -> usize {
    if n <= 1 {
        return 0;
    }
    let x = RNG_SEED.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed);
    let mut z = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (z ^ (z >> 31)) as usize % n
}

/// Port of Go `pickSprite(a, turn, set)` (busy.go).
pub fn pick_sprite(a: &Arc<Agent>, turn: GoTime, set: &Settings) -> BusyPick {
    let map = BUSY_PICKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut picks = map.lock();
    let full_pool = sprite_pool(&set.sprites, &set.sprites_off);
    if let Some(prev) = picks.get(&a.uid) {
        if prev.turn == turn && full_pool.iter().any(|n| n == &prev.name) {
            return prev.clone();
        }
    }
    let mut pool = full_pool.clone();
    if let Some(prev) = picks.get(&a.uid) {
        if pool.len() > 1 {
            pool.retain(|n| n != &prev.name);
        }
    }
    let mut name = if pool.is_empty() {
        "train".to_string()
    } else {
        pool[next_rand(pool.len())].clone()
    };
    if let Some(hub) = a.hub() {
        name = hub.scripts().pick_sprite(a, &name, &full_pool);
    }
    let p = BusyPick {
        turn,
        name,
        still: sb_platform::reduce_motion(),
    };
    picks.insert(a.uid, p.clone());
    p
}

/// Port of Go `nextBeat(now)` (busy.go).
pub fn next_beat(now: SystemTime) -> Duration {
    let ns = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let step = BUSY_FRAME.as_nanos();
    Duration::from_nanos((step - (ns % step)) as u64)
}

// ---------------------------------------------------------------- uiRenderer

struct UiRenderer<'a> {
    v: Option<&'a mut View>,
    act: Rc<dyn UiActor>,
    nodes: usize,
}

/// Port of Go `renderUI(v, act, root, data, session)` (ui_render.go).
pub fn render_ui(
    v: Option<&mut View>,
    act: Rc<dyn UiActor>,
    root: Option<&uiscript::Node>,
    data: &Map<String, Value>,
    session: Option<Value>,
) -> anyhow::Result<Node> {
    let res = catch_unwind(AssertUnwindSafe(move || -> anyhow::Result<Node> {
        let Some(root) = root else {
            anyhow::bail!("the slot is empty");
        };
        let owned_slot;
        let root = if root.r#type == SCRIPT_SLOT_TYPE {
            let sh = v
                .as_ref()
                .and_then(|vv| {
                    vv.hub
                        .scripts()
                        .as_any()
                        .downcast_ref::<sb_scripts::ScriptHost>()
                        .cloned()
                });
            let Some(sh) = sh else {
                anyhow::bail!("scripted slots are not installed");
            };
            owned_slot = sh
                .slot_node(&root.text, data.clone(), session.clone())
                .map_err(anyhow::Error::msg)?;
            &owned_slot
        } else {
            root
        };
        let mut r = UiRenderer { v, act, nodes: 0 };
        let sc = uiscript::new_scope(data.clone(), session);
        let nodes = r.expand(root, &sc)?;
        match nodes.len() {
            0 => Ok(panel().no_fade()),
            1 => Ok(nodes[0].no_fade()),
            _ => Ok(vstack().gap(0.0).align(Align::Stretch).kids(nodes).no_fade()),
        }
    }));
    match res {
        Ok(r) => r,
        Err(p) => {
            let msg = if let Some(s) = p.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = p.downcast_ref::<String>() {
                s.clone()
            } else {
                "panic".to_string()
            };
            anyhow::bail!("the interface failed while rendering: {msg}");
        }
    }
}

impl<'a> UiRenderer<'a> {
    fn view(&self) -> &View {
        self.v.as_deref().expect("nil view")
    }

    fn view_mut(&mut self) -> &mut View {
        self.v.as_deref_mut().expect("nil view")
    }

    fn add(&mut self, k: usize) -> anyhow::Result<()> {
        self.nodes += k;
        if self.nodes > UI_MAX_NODES {
            anyhow::bail!("the slot renders more than {UI_MAX_NODES} nodes");
        }
        Ok(())
    }

    fn count(&mut self, n: &Node) -> anyhow::Result<()> {
        self.add(1)?;
        for k in n.children() {
            self.count(&k)?;
        }
        Ok(())
    }

    fn expand(&mut self, n: &uiscript::Node, sc: &Scope) -> anyhow::Result<Vec<Node>> {
        if n.r#type == "table" {
            let node = self.table(n, sc)?;
            return Ok(vec![node]);
        }
        let scopes = sc
            .expand(n)
            .map_err(|e| anyhow::anyhow!("{}: {e}", n.r#type))?;
        let mut out = Vec::with_capacity(scopes.len());
        for s in scopes {
            let node = self.node(n, &s)?;
            out.push(node);
        }
        Ok(out)
    }

    fn node(&mut self, n: &uiscript::Node, sc: &Scope) -> anyhow::Result<Node> {
        let typ = n.r#type.as_str();
        if uiscript::COMPONENTS.contains_key(typ) {
            let node = self
                .component(n, sc)
                .map_err(|e| anyhow::anyhow!("{typ}: {e}"))?;
            self.count(&node)?;
            self.size_props(&node, n, sc)
                .map_err(|e| anyhow::anyhow!("{typ}: {e}"))?;
            return Ok(node);
        }
        if !uiscript::NATIVE_TYPES.contains_key(typ) {
            anyhow::bail!("unknown node type {:?}", typ);
        }
        if !n.kids.is_empty() && !uiscript::CONTAINERS.contains_key(typ) {
            anyhow::bail!("{typ} cannot hold kids");
        }
        let text = sc
            .interp(&n.text)
            .map_err(|e| anyhow::anyhow!("{typ} text: {e}"))?;
        let mut holder: Option<Node> = None;
        let node = match typ {
            "panel" => panel(),
            "vstack" => vstack(),
            "hstack" => hstack(),
            "grid" => {
                let mut cols = 1i32;
                if let Some(v) = self
                    .num(sc, n.props.get("columns"))
                    .map_err(|e| anyhow::anyhow!("grid columns: {e}"))?
                {
                    if v >= 1.0 {
                        cols = v as i32;
                    }
                }
                grid(grid_cols(cols))
            }
            "scroll" => {
                let h = vstack().align(Align::Stretch).anchor(A {
                    left: px(0.0),
                    right: px(0.0),
                    top: px(0.0),
                    ..A::default()
                });
                holder = Some(h.clone());
                scroll().kids([h])
            }
            "glass" => glass(),
            "label" => label(&text),
            "richtext" => rich_text([Span::new(&text)]).wrap(),
            "button" => button(&text),
            "progress" => {
                let v = self
                    .num(sc, n.props.get("value"))
                    .map_err(|e| anyhow::anyhow!("progress value: {e}"))?
                    .unwrap_or(0.0);
                progress(v.clamp(0.0, 1.0))
            }
            "image" => {
                let src = self
                    .str_val(sc, n.props.get("src"))
                    .map_err(|e| anyhow::anyhow!("image src: {e}"))?;
                if !src.starts_with("data:image/") {
                    anyhow::bail!("image src must be a data:image/ URI");
                }
                image(src)
            }
            _ => unreachable!(),
        };
        self.add(1)?;
        if holder.is_some() {
            self.add(1)?;
        }
        self.props(&node, holder.as_ref(), n, sc)
            .map_err(|e| anyhow::anyhow!("{typ}: {e}"))?;
        let parent = holder.as_ref().unwrap_or(&node);
        for k in &n.kids {
            let Some(k) = k else {
                anyhow::bail!("null node");
            };
            let kids = self.expand(k, sc)?;
            for c in kids {
                parent.add(c);
            }
        }
        if let Some(on_click) = &n.on_click {
            let a = sc
                .action(on_click)
                .map_err(|e| anyhow::anyhow!("{typ} onClick: {e}"))?;
            return self.clickable(node, typ, a);
        }
        Ok(node)
    }

    fn table(&mut self, n: &uiscript::Node, sc: &Scope) -> anyhow::Result<Node> {
        let cols_val = n.props.get("columns").unwrap_or(&Value::Null);
        let cols = uiscript::columns(cols_val).map_err(|e| anyhow::anyhow!("table: {e}"))?;
        if cols.len() != n.kids.len() {
            anyhow::bail!("table: {} columns and {} kids", cols.len(), n.kids.len());
        }
        let gap = self
            .num(sc, n.props.get("gap"))
            .map_err(|e| anyhow::anyhow!("table gap: {e}"))?
            .unwrap_or(12.0);
        let row_h = self
            .num(sc, n.props.get("rowHeight"))
            .map_err(|e| anyhow::anyhow!("table rowHeight: {e}"))?
            .unwrap_or(32.0);
        let mut head = true;
        if let Some(v) = self
            .value(sc, n.props.get("header"))
            .map_err(|e| anyhow::anyhow!("table header: {e}"))?
        {
            if let Some(b) = v.as_bool() {
                head = b;
            }
        }
        let align = self
            .str_val(sc, n.props.get("align"))
            .map_err(|e| anyhow::anyhow!("table align: {e}"))?;
        let pad = self
            .num(sc, n.props.get("pad"))
            .map_err(|e| anyhow::anyhow!("table pad: {e}"))?
            .unwrap_or(0.0);
        let mut natural = 16.0 + 2.0 * pad + gap * (cols.len().saturating_sub(1) as f64);
        let mut specs = Vec::with_capacity(cols.len());
        for (i, c) in cols.iter().enumerate() {
            let a_str = if !c.align.is_empty() {
                c.align.as_str()
            } else if !align.is_empty() {
                align.as_str()
            } else {
                "start"
            };
            let Some(al) = parse_align(a_str) else {
                anyhow::bail!(
                    "table column {} align {:?} is not start, center, end or stretch",
                    i + 1,
                    a_str
                );
            };
            let mut spec = GridCol {
                px: c.width,
                weight: c.weight,
                align: Some(al),
            };
            if c.width <= 0.0 && c.weight <= 0.0 {
                spec.weight = 1.0;
            }
            natural += spec.px + spec.weight * UI_TABLE_WEIGHT;
            specs.push(spec);
        }
        let box_ = vstack().gap(0.0).align(Align::Stretch).anchor(fill());
        let frame = panel().w(natural).kids([box_.clone()]);
        if !n.props.contains_key("width") {
            frame.anchor(A {
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                ..A::default()
            });
        }
        self.add(2)?;
        self.props(&frame, Some(&box_), n, sc)
            .map_err(|e| anyhow::anyhow!("table: {e}"))?;
        let inset = A {
            left: px(8.0),
            right: px(8.0),
            center_y: px(0.0),
            ..A::default()
        };
        let line = || panel().h(1.0).bg("$edgeSoft");
        if head {
            let g = grid(specs.clone()).col_gap(gap);
            for (i, c) in cols.iter().enumerate() {
                let title = sc
                    .interp(&c.title)
                    .map_err(|e| anyhow::anyhow!("table column {} title: {e}", i + 1))?;
                g.add(
                    label(title)
                        .font_size(11.0)
                        .weight(650)
                        .color("$inkDim")
                        .clips(),
                );
            }
            box_.add(panel().h(28.0).kids([g.anchor(inset)]));
            box_.add(line());
            self.add(3 + cols.len())?;
        }
        let rows = sc.expand(n).map_err(|e| anyhow::anyhow!("table: {e}"))?;
        for (i, rs) in rows.iter().enumerate() {
            let g = grid(specs.clone()).col_gap(gap);
            for k in &n.kids {
                let Some(k) = k else {
                    anyhow::bail!("null node");
                };
                let cells = self.expand(k, rs)?;
                match cells.len() {
                    0 => {
                        g.add(panel());
                    }
                    1 => {
                        g.add(cells[0].clone());
                    }
                    _ => {
                        g.add(hstack().gap(6.0).align(Align::Center).kids(cells));
                    }
                }
            }
            let row = panel().h(row_h.max(ui_natural_h(&g) + 8.0)).clips();
            if let Some(on_click) = &n.on_click {
                let a = rs
                    .action(on_click)
                    .map_err(|e| anyhow::anyhow!("table onClick: {e}"))?;
                let h = self.view().hub.clone();
                let act = self.act.clone();
                row.add(
                    glass()
                        .hover_fill("$hover")
                        .radius(6.0)
                        .anchor(fill())
                        .on_pick(move |_, _, _| ui_do(&*act, &h, &a)),
                );
            }
            if i > 0 {
                box_.add(line());
            }
            row.add(g.anchor(inset));
            box_.add(row);
            self.add(4)?;
        }
        if !n.props.contains_key("height") {
            frame.h(ui_natural_h(&box_));
        }
        Ok(frame)
    }

    fn clickable(&mut self, node: Node, typ: &str, a: Action) -> anyhow::Result<Node> {
        let h = self.view().hub.clone();
        let act = self.act.clone();
        let run = Rc::new(move || ui_do(&*act, &h, &a));
        match typ {
            "button" => {
                let r = run.clone();
                return Ok(node.on_click(move || r()));
            }
            "glass" => {
                let r = run.clone();
                return Ok(node.on_pick(move |_, _, _| r()));
            }
            _ => {}
        }
        let r = run.clone();
        let g = glass().anchor(fill()).on_pick(move |_, _, _| r());
        if typ == "panel" {
            let kids = node.children();
            node.clear();
            let mut all = Vec::with_capacity(kids.len() + 1);
            all.push(g);
            all.extend(kids);
            self.add(1)?;
            return Ok(node.kids(all));
        }
        let wrap = panel().h(ui_natural_h(&node));
        for k in ["width", "stack", "anchors"] {
            let v = node.prop(k);
            if !v.is_null() {
                wrap.set_prop(k, v);
            }
        }
        self.add(2)?;
        Ok(wrap.kids([g, node.anchor(fill())]))
    }

    fn value(&self, sc: &Scope, v: Option<&Value>) -> anyhow::Result<Option<Value>> {
        let Some(v) = v else {
            return Ok(None);
        };
        if v.is_null() {
            return Ok(None);
        }
        let got = sc.value(v)?;
        if got.is_null() {
            Ok(None)
        } else {
            Ok(Some(got))
        }
    }

    fn num(&self, sc: &Scope, v: Option<&Value>) -> anyhow::Result<Option<f64>> {
        let Some(got) = self.value(sc, v)? else {
            return Ok(None);
        };
        let Some(n) = uiscript::number(&got) else {
            anyhow::bail!("{got} is not a number");
        };
        Ok(Some(n))
    }

    fn str_val(&self, sc: &Scope, v: Option<&Value>) -> anyhow::Result<String> {
        let Some(got) = self.value(sc, v)? else {
            return Ok(String::new());
        };
        let Some(s) = got.as_str() else {
            anyhow::bail!("{got} is not text");
        };
        Ok(s.to_string())
    }

    fn size_props(&self, node: &Node, n: &uiscript::Node, sc: &Scope) -> anyhow::Result<()> {
        for k in ["width", "height", "fill"] {
            if let Some(v) = self
                .num(sc, n.props.get(k))
                .map_err(|e| anyhow::anyhow!("{k}: {e}"))?
            {
                match k {
                    "width" => {
                        node.w(v);
                    }
                    "height" => {
                        node.h(v);
                    }
                    "fill" => {
                        node.fill(v);
                    }
                    _ => {}
                }
            }
        }
        let anc = self
            .str_val(sc, n.props.get("anchor"))
            .map_err(|e| anyhow::anyhow!("anchor: {e}"))?;
        if !anc.is_empty() {
            let Some(a) = ui_anchor_of(&anc) else {
                anyhow::bail!("anchor {:?} is not fill, center, top, bottom, left or right", anc);
            };
            node.anchor(a);
        }
        Ok(())
    }

    fn props(
        &self,
        node: &Node,
        holder: Option<&Node>,
        n: &uiscript::Node,
        sc: &Scope,
    ) -> anyhow::Result<()> {
        self.size_props(node, n, sc)?;
        let inner = holder.unwrap_or(node);
        for k in ["pad", "gap", "borderWidth", "radius", "fontSize", "weight"] {
            let Some(v) = self
                .num(sc, n.props.get(k))
                .map_err(|e| anyhow::anyhow!("{k}: {e}"))?
            else {
                continue;
            };
            match k {
                "pad" => {
                    inner.pad(v);
                }
                "gap" => match n.r#type.as_str() {
                    "grid" => {
                        node.col_gap(v).row_gap(v);
                    }
                    "table" => {}
                    _ => {
                        inner.gap(v);
                    }
                },
                "radius" => {
                    node.radius(v);
                }
                "fontSize" => {
                    node.font_size(v);
                }
                "weight" => {
                    node.weight(v as i32);
                }
                _ => {}
            }
        }
        let mut strs: HashMap<&str, String> = HashMap::new();
        for k in ["align", "bg", "color", "border", "tip"] {
            let s = self
                .str_val(sc, n.props.get(k))
                .map_err(|e| anyhow::anyhow!("{k}: {e}"))?;
            strs.insert(k, s);
        }
        if let Some(s) = strs.get("align").filter(|s| !s.is_empty()) {
            let Some(al) = parse_align(s) else {
                anyhow::bail!("align {:?} is not start, center, end or stretch", s);
            };
            if n.r#type != "table" {
                inner.align(al);
            }
        }
        for k in ["bg", "color", "border"] {
            if let Some(s) = strs.get(k).filter(|s| !s.is_empty()) {
                if !uiscript::HEX.is_match(s) && !uiscript::TOK_REF.is_match(s) {
                    anyhow::bail!("{k} {:?} is not a theme token or #rrggbb", s);
                }
            }
        }
        if let Some(s) = strs.get("bg").filter(|s| !s.is_empty()) {
            node.bg(s);
        }
        if let Some(s) = strs.get("color").filter(|s| !s.is_empty()) {
            node.color(s);
        }
        let bw = self.num(sc, n.props.get("borderWidth"))?;
        let border = strs.get("border").map(String::as_str).unwrap_or("");
        if !border.is_empty() || bw.is_some() {
            let col = if border.is_empty() { "$edge" } else { border };
            let width = bw.unwrap_or(1.0);
            node.border(col, width);
        }
        if let Some(s) = strs.get("tip").filter(|s| !s.is_empty()) {
            node.tip(s);
        }
        if let Some(v) = self
            .value(sc, n.props.get("mono"))
            .map_err(|e| anyhow::anyhow!("mono: {e}"))?
        {
            if v.as_bool() == Some(true) {
                node.mono();
            }
        }
        Ok(())
    }

    fn agent(&self, n: &uiscript::Node, sc: &Scope) -> anyhow::Result<Arc<Agent>> {
        let id = self.str_val(sc, n.props.get("session"))?;
        if id.is_empty() {
            anyhow::bail!("no session given");
        }
        for a in self.view().hub.agents() {
            if a.meta().id == id {
                return Ok(a);
            }
        }
        anyhow::bail!("no session {:?}", id);
    }

    fn component(&mut self, n: &uiscript::Node, sc: &Scope) -> anyhow::Result<Node> {
        match n.r#type.as_str() {
            "sb.inbox" => return self.inbox(sc),
            "sb.limits" => return Ok(self.limits()),
            "sb.goals" => return Ok(self.goals()),
            _ => {}
        }
        let a = self.agent(n, sc)?;
        let s = a.snapshot();
        match n.r#type.as_str() {
            "sb.tile" => {
                let v = self.view_mut();
                if let Some(h) = v.hooks.wall.clone() {
                    if let Some((node, _, _)) = h.render_tile_node(v, &a, &s) {
                        return Ok(node);
                    }
                }
                Ok(fallback_tile_node(&v.set, &s))
            }
            "sb.stateDot" => {
                let set = &self.view().set;
                Ok(StateMark::new(
                    set,
                    None,
                    state_icon(s.state),
                    14.0,
                    &format!("${}", state_token(s.state)),
                )
                .box_)
            }
            "sb.sprite" => Ok(self.sprite(&a, &s)),
            "sb.activity" => Ok(self.activity(&a, &s)),
            _ => anyhow::bail!("unknown component"),
        }
    }

    fn sprite(&self, a: &Arc<Agent>, s: &Snapshot) -> Node {
        if s.state != State::Working && s.state != State::Starting {
            return panel().w(BUSY_W).h(BUSY_H);
        }
        let set = self.view().set.clone();
        let p = pick_sprite(a, s.turn_from, &set);
        let (sp, _) = sprite_named(&set.sprites, &p.name);
        let frames = sp.frames.max(1) as usize;
        let frame = if !p.still {
            let elapsed_ns = (clock::now().0 - s.turn_from.0).num_nanoseconds().unwrap_or(0);
            let idx = elapsed_ns / BUSY_FRAME.as_nanos() as i64;
            (idx.max(0) as usize) % frames
        } else {
            sp.still.max(0) as usize
        };
        let toks = theme_tokens_for(&set, &set.theme);
        let img = image(sprite_frame(&set.sprites, &toks, &p.name, frame as i64))
            .w(BUSY_W)
            .h(BUSY_H);
        if let Some(sess) = self.view().s.clone() {
            if !p.still {
                let urls: Vec<String> = (0..frames)
                    .map(|i| sprite_frame(&set.sprites, &toks, &p.name, i as i64))
                    .collect();
                sess.preload(urls);
                let anim = Rc::new(RefCell::new(UiSpriteAnim {
                    s: sess.clone(),
                    img: img.clone(),
                    set,
                    name: p.name,
                    frames,
                    frame,
                }));
                schedule_sprite_anim(anim, next_beat(SystemTime::now()));
            }
        }
        img
    }

    fn activity(&self, a: &Arc<Agent>, s: &Snapshot) -> Node {
        let host_st = self.view().hub.hosts().host_state(&s.meta.host);
        let (mut status, color) = status_spans(s, host_st);
        for sp in &mut status {
            sp.mono = true;
        }
        let text = span_text(&status);
        let me = self.view().weak();
        let lbl = preview_text(status, move |raw| {
            if let Some(v) = me.upgrade() {
                v.borrow().open_link(raw);
            }
        })
        .font_size(12.0)
        .color(color)
        .fill(1.0);
        let mut fx = Glint::new(lbl.clone());
        fx.set(&self.view().set, &text, 12.0, true, thinking(s));
        let row = hstack().gap(BUSY_PAD).align(Align::Center).h(30.0).clips();
        if s.state == State::Working || s.state == State::Starting {
            row.add(self.sprite(a, s));
        }
        row.add(lbl);
        row
    }

    fn inbox(&mut self, sc: &Scope) -> anyhow::Result<Node> {
        let rows: Vec<Value> = sc
            .lookup("groups.need")
            .and_then(|(v, _)| uiscript::items(v))
            .map(|s| s.to_vec())
            .unwrap_or_default();
        let mut by_id: HashMap<String, Arc<Agent>> = HashMap::new();
        for a in self.view().hub.agents() {
            by_id.insert(a.meta().id, a);
        }
        let box_ = vstack().gap(10.0).align(Align::Stretch);
        if rows.is_empty() {
            return Ok(box_);
        }
        let body = vstack().gap(8.0).align(Align::Stretch);
        let mut shown = 0usize;
        for row in &rows {
            let Some(id) = row.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(a) = by_id.get(id).cloned() else {
                continue;
            };
            shown += 1;
            if shown > 5 {
                continue;
            }
            let snap = a.snapshot();
            let v = self.view_mut();
            let picked = if let Some(h) = v.hooks.wall.clone() {
                h.render_tile_node(v, &a, &snap)
            } else {
                None
            };
            match picked {
                Some((_, _, Some(row_node))) if rows.len() > 3 => {
                    body.add(row_node);
                }
                Some((_, Some(card_node), _)) => {
                    body.add(card_node);
                }
                Some((node, _, _)) => {
                    body.add(node);
                }
                None => {
                    body.add(fallback_tile_node(&v.set, &snap));
                }
            }
        }
        if shown > 5 {
            let act = self.act.clone();
            body.add(
                panel()
                    .h(40.0)
                    .bg("$panel")
                    .radius(10.0)
                    .border("$edgeSoft", 1.0)
                    .kids([
                        glass()
                            .hover_fill("$hover")
                            .anchor(fill())
                            .on_pick(move |_, _, _| act.ui_next_waiting()),
                        hstack()
                            .gap(8.0)
                            .align(Align::Center)
                            .anchor(A {
                                left: px(16.0),
                                center_y: px(0.0),
                                ..A::default()
                            })
                            .kids([
                                label(format!("{} more waiting", shown - 5))
                                    .font_size(13.0)
                                    .color("$inkDim"),
                                kbd(&format!("{MOD_LABEL}J")),
                            ]),
                    ]),
            );
        }
        let k_allow = format!("A  {MOD_LABEL}Y");
        let k_deny = format!("D  {SHIFT_LABEL}{MOD_LABEL}D");
        let k_always = format!("{SHIFT_LABEL}A  {SHIFT_LABEL}{MOD_LABEL}Y");
        let k_next = format!("{MOD_LABEL}J");
        let head = hstack().gap(8.0).align(Align::Center).kids([
            label(state_word("need").to_uppercase())
                .font_size(11.0)
                .weight(650)
                .color("$inkDim"),
            label(shown.to_string())
                .font_size(11.0)
                .weight(600)
                .color("$inkFaint"),
            panel().fill(1.0),
            hints(&[
                (&k_allow, "allow"),
                (&k_deny, "deny"),
                (&k_always, "always"),
                (&k_next, "next"),
                ("Enter", "open"),
            ]),
        ]);
        Ok(box_.kids([head, body]))
    }

    fn goals(&mut self) -> Node {
        let box_ = vstack().align(Align::Start);
        let v = self.view_mut();
        if let Some(goals) = v.goals.clone() {
            box_.add(goals);
            v.ui_goals = Some(box_.clone());
        }
        box_
    }

    fn limits(&self) -> Node {
        let box_ = hstack().gap(24.0).align(Align::Center);
        let all = hub_limits(&self.view().hub);
        for p in limit_keys(all.keys()) {
            let Some(l) = all.get(&p) else {
                continue;
            };
            if !l.has_five && !l.has_week {
                continue;
            }
            let group = hstack()
                .gap(10.0)
                .align(Align::Center)
                .kids([label(limit_name(&p)).font_size(12.0).color("$inkFaint")]);
            if l.has_five {
                group.add(limit_meter("5h", "5-hour", l.five, l.five_resets));
            }
            if l.has_week {
                group.add(limit_meter("7d", "Weekly", l.week, l.week_resets));
            }
            box_.add(group);
        }
        box_
    }
}

struct UiSpriteAnim {
    s: Session,
    img: Node,
    set: Settings,
    name: String,
    frames: usize,
    frame: usize,
}

fn schedule_sprite_anim(anim: Rc<RefCell<UiSpriteAnim>>, d: Duration) {
    let s = anim.borrow().s.clone();
    let pinned = s.pin(anim);
    std::thread::spawn(move || {
        std::thread::sleep(d);
        pinned.update(move |anim_rc| {
            let next_d = {
                let mut an = anim_rc.borrow_mut();
                if an.s.done().is_done() || an.img.parent().is_none() {
                    return;
                }
                if !an.s.visible() {
                    BUSY_HIDDEN
                } else {
                    an.frame = (an.frame + 1) % an.frames.max(1);
                    let toks = theme_tokens_for(&an.set, &an.set.theme);
                    an.img.set_src(sprite_frame(
                        &an.set.sprites,
                        &toks,
                        &an.name,
                        an.frame as i64,
                    ));
                    next_beat(SystemTime::now())
                }
            };
            schedule_sprite_anim(anim_rc.clone(), next_d);
        });
    });
}

/// Stand-in tile subtree when `WallHooks` is not installed (still renders realistic ~17 nodes
/// so node-cap tests and standalone `sb.tile` rendering work identically to Go).
fn fallback_tile_node(set: &Settings, s: &Snapshot) -> Node {
    let mark = StateMark::new(
        set,
        None,
        state_icon(s.state),
        14.0,
        &format!("${}", state_token(s.state)),
    );
    let head = hstack().gap(8.0).align(Align::Center).kids([
        mark.box_,
        label(&s.meta.title).font_size(14.0).weight(650).fill(1.0),
        label(&s.meta.provider).font_size(11.0).color("$inkFaint"),
    ]);
    let body = vstack().gap(4.0).kids([
        label(&s.activity).font_size(12.0).color("$inkDim"),
        label(&s.meta.cwd).font_size(11.0).color("$inkFaint"),
    ]);
    let foot = hstack().gap(6.0).kids([
        panel().w(8.0).h(8.0),
        label(&s.branch).font_size(11.0).color("$inkFaint"),
        panel().fill(1.0),
        label(s.state.to_string()).font_size(11.0).color("$inkDim"),
    ]);
    panel()
        .h(138.0)
        .bg("$panel")
        .radius(12.0)
        .border("$edge", 1.0)
        .kids([
            glass().anchor(fill()),
            vstack()
                .pad(14.0)
                .gap(8.0)
                .anchor(fill())
                .kids([head, body, foot]),
        ])
}

fn parse_align(s: &str) -> Option<Align> {
    match s {
        "start" => Some(Align::Start),
        "center" => Some(Align::Center),
        "end" => Some(Align::End),
        "stretch" => Some(Align::Stretch),
        _ => None,
    }
}

/// Port of Go `uiAnchorOf(s)` (ui_render.go).
pub fn ui_anchor_of(s: &str) -> Option<A> {
    let z = px(0.0);
    match s {
        "fill" => Some(fill()),
        "center" => Some(A {
            center_x: z,
            center_y: z,
            ..A::default()
        }),
        "top" => Some(A {
            left: z,
            right: z,
            top: z,
            ..A::default()
        }),
        "bottom" => Some(A {
            left: z,
            right: z,
            bottom: z,
            ..A::default()
        }),
        "left" => Some(A {
            left: z,
            top: z,
            bottom: z,
            ..A::default()
        }),
        "right" => Some(A {
            right: z,
            top: z,
            bottom: z,
            ..A::default()
        }),
        _ => None,
    }
}

/// Port of Go `uiNaturalH(n)` (ui_render.go).
pub fn ui_natural_h(n: &Node) -> f64 {
    if let Some(h) = n.prop_f64("height") {
        return h;
    }
    let pad = n.prop_f64("padding").unwrap_or(0.0);
    let gap = n.prop_f64("spacing").unwrap_or(8.0);
    let kids = n.children();
    match n.node_type() {
        WireType::Label | WireType::RichText => {
            let size = n.prop_f64("size").unwrap_or(13.0);
            (size * 1.25).ceil()
        }
        WireType::Button => 26.0,
        WireType::Progress => 6.0,
        WireType::VStack => {
            let mut h = 0.0;
            for (i, k) in kids.iter().enumerate() {
                if i > 0 {
                    h += gap;
                }
                h += ui_natural_h(k);
            }
            h + 2.0 * pad
        }
        WireType::HStack => {
            let mut h = 0.0f64;
            for k in &kids {
                h = h.max(ui_natural_h(k));
            }
            h + 2.0 * pad
        }
        WireType::Grid => {
            if let Some(c) = n.prop("columns").as_array() {
                if !c.is_empty() {
                    let rg = n.prop_f64("rowGap").unwrap_or(0.0);
                    let cols = c.len();
                    let mut h = 0.0;
                    let mut row = 0.0f64;
                    for (i, k) in kids.iter().enumerate() {
                        row = row.max(ui_natural_h(k));
                        if (i + 1) % cols == 0 || i + 1 == kids.len() {
                            if h > 0.0 {
                                h += rg;
                            }
                            h += row;
                            row = 0.0;
                        }
                    }
                    return h + 2.0 * pad;
                }
            }
            0.0
        }
        _ => 0.0,
    }
}

#[cfg(test)]
pub(crate) mod test_helpers {
    use super::*;

    pub fn ui_walk(n: &Node, f: &mut impl FnMut(&Node)) {
        f(n);
        for k in n.children() {
            ui_walk(&k, f);
        }
    }

    pub fn ui_texts(n: &Node) -> Vec<String> {
        let mut out = Vec::new();
        ui_walk(n, &mut |x| match x.node_type() {
            WireType::Label => {
                if let Some(s) = x.prop_str("text") {
                    if !s.is_empty() {
                        out.push(s);
                    }
                }
            }
            WireType::Button => {
                if let Some(s) = x.prop_str("label") {
                    out.push(s);
                }
            }
            WireType::RichText => {
                if let Some(spans) = x.spans() {
                    for sp in spans {
                        out.push(sp.text);
                    }
                }
            }
            _ => {}
        });
        out
    }

    pub fn wall_session(h: &Arc<Hub>, mut m: sb_core::Meta) -> Arc<Agent> {
        if m.id.is_empty() {
            m.id = sb_core::agent::new_id();
        }
        let a = Agent::new(Arc::downgrade(h), m);
        h.mu.lock().agents.push(a.clone());
        a
    }
}

#[cfg(test)]
mod tests {
    use super::test_helpers::*;
    use super::*;
    use crate::ui_slots::{ui_data, UiViewState};
    use crate::view::ViewRef;
    use caution::{mem_pair, serve_conn, Conn, Options};
    use chrono::Duration as ChronoDuration;
    use sb_core::{Limits, Meta, Pending};
    use std::collections::BTreeMap;

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct UiCall {
        name: String,
        arg: String,
    }

    #[derive(Default)]
    struct FakeActor {
        calls: parking_lot::Mutex<Vec<UiCall>>,
    }

    impl FakeActor {
        fn rec(&self, name: impl Into<String>, arg: impl Into<String>) {
            self.calls.lock().push(UiCall {
                name: name.into(),
                arg: arg.into(),
            });
        }
    }

    impl UiActor for FakeActor {
        fn ui_open_session(&self, a: &Arc<Agent>) {
            self.rec("open_session", a.meta().title);
        }
        fn ui_new_session(&self) {
            self.rec("new_session", "");
        }
        fn ui_focus_input(&self) {
            self.rec("focus_input", "");
        }
        fn ui_open_palette(&self) {
            self.rec("open_palette", "");
        }
        fn ui_next_waiting(&self) {
            self.rec("next_waiting", "");
        }
        fn ui_show_wall(&self) {
            self.rec("show_board", "");
        }
        fn ui_open_settings(&self) {
            self.rec("open_settings", "");
        }
        fn ui_answer(&self, a: &Arc<Agent>, allow: bool, always: bool) {
            self.rec(format!("answer allow={allow} always={always}"), a.meta().title);
        }
        fn ui_interrupt(&self, a: &Arc<Agent>) {
            self.rec("interrupt", a.meta().title);
        }
        fn ui_filter_goal(&self, goal: &str) {
            self.rec("filter_goal", goal);
        }
        fn ui_clear_filter(&self) {
            self.rec("clear_filter", "");
        }
        fn ui_stop_session(&self, a: &Arc<Agent>) {
            self.rec("stop_session", a.meta().title);
        }
        fn ui_remove_session(&self, a: &Arc<Agent>) {
            self.rec("remove_session", a.meta().title);
        }
        fn ui_mark_goal_done(&self, goal: &str) {
            self.rec("mark_goal_done", goal);
        }
        fn ui_open_archive(&self) {
            self.rec("open_archive", "");
        }
        fn ui_run_command(&self, name: &str) {
            self.rec("run_command", name);
        }
    }

    struct UiWorld {
        h: Arc<Hub>,
        v: ViewRef,
        act: Rc<FakeActor>,
        arthur: Arc<Agent>,
        ford: Arc<Agent>,
        #[allow(dead_code)]
        zaphod: Arc<Agent>,
        #[allow(dead_code)]
        trillian: Arc<Agent>,
        #[allow(dead_code)]
        marvin: Arc<Agent>,
    }

    fn fixture() -> UiWorld {
        let now = GoTime::now();
        let h = Hub::new(BTreeMap::new(), "");
        let arthur = wall_session(
            &h,
            Meta {
                title: "Arthur Dent".into(),
                provider: "claude".into(),
                cwd: "/earth".into(),
                goal: "Find the Question".into(),
                ..Default::default()
            },
        );
        {
            let mut i = arthur.mu.lock();
            i.state = State::NeedsYou;
            i.cost = 4.2;
            i.turn_from = GoTime(now.0 - ChronoDuration::seconds(90));
            let mut input = Map::new();
            input.insert("command".into(), Value::String("make tea".into()));
            i.pending.push(Arc::new(Pending {
                req_id: "tea".into(),
                tool: "Bash".into(),
                summary: "make tea".into(),
                input,
                ..Default::default()
            }));
        }
        let ford = wall_session(
            &h,
            Meta {
                title: "Ford Prefect".into(),
                provider: "codex".into(),
                cwd: "/betelgeuse".into(),
                goal: "Find the Question".into(),
                ..Default::default()
            },
        );
        {
            let mut i = ford.mu.lock();
            i.state = State::Working;
            i.cost = 0.5;
            i.turn_from = GoTime(now.0 - ChronoDuration::seconds(42));
            i.activity = "Thinking".into();
        }
        let zaphod = wall_session(
            &h,
            Meta {
                title: "Zaphod Beeblebrox".into(),
                provider: "gemini".into(),
                cwd: "/heart-of-gold".into(),
                ..Default::default()
            },
        );
        {
            let mut i = zaphod.mu.lock();
            i.state = State::Working;
            i.cost = 12.0;
            i.turn_from = GoTime(now.0 - ChronoDuration::seconds(5));
            i.activity = "Read improbability.go".into();
        }
        let trillian = wall_session(
            &h,
            Meta {
                title: "Trillian".into(),
                provider: "claude".into(),
                cwd: "/heart-of-gold".into(),
                ..Default::default()
            },
        );
        trillian.mu.lock().state = State::Done;
        let marvin = wall_session(
            &h,
            Meta {
                title: "Marvin".into(),
                provider: "claude".into(),
                cwd: "/heart-of-gold".into(),
                ..Default::default()
            },
        );
        {
            let mut i = marvin.mu.lock();
            i.state = State::Failed;
            i.err = "Brain the size of a planet".into();
        }
        {
            let mut hi = h.mu.lock();
            hi.limits.insert(
                "claude".into(),
                Limits {
                    five: 64.0,
                    week: 30.0,
                    has_five: true,
                    has_week: true,
                    five_resets: GoTime(now.0 + ChronoDuration::hours(2)),
                    ..Default::default()
                },
            );
            hi.limits.insert(
                "codex".into(),
                Limits {
                    week: 12.0,
                    has_week: true,
                    ..Default::default()
                },
            );
        }
        let v = View::new(None, h.clone(), false);
        UiWorld {
            h,
            v,
            act: Rc::new(FakeActor::default()),
            arthur,
            ford,
            zaphod,
            trillian,
            marvin,
        }
    }

    impl UiWorld {
        fn data(&self) -> Map<String, Value> {
            ui_data(
                &self.h,
                UiViewState {
                    selected: None,
                    goal: String::new(),
                    project: String::new(),
                    columns: 3,
                    width: 1400.0,
                },
            )
        }

        fn row(&self, a: &Arc<Agent>) -> Value {
            let id = a.meta().id;
            self.data()["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r.get("id").and_then(|v| v.as_str()) == Some(id.as_str()))
                .cloned()
                .unwrap()
        }

        fn render(&self, ui: &uiscript::Interface, slot: &str, session: Option<Value>) -> Node {
            let node_def = ui
                .slots
                .as_ref()
                .and_then(|s| s.get(slot))
                .and_then(|o| o.as_ref());
            let mut v = self.v.borrow_mut();
            render_ui(Some(&mut v), self.act.clone(), node_def, &self.data(), session)
                .unwrap_or_else(|e| panic!("render {slot}: {e}"))
        }
    }

    fn ui_parse(src: &str) -> uiscript::Interface {
        uiscript::parse(src.as_bytes()).unwrap_or_else(|e| panic!("parse: {e:?}"))
    }

    /// Mounts a rendered slot in a live in-memory `caution` session, clicks/picks the clickable
    /// node over the wire, and returns the recorded `FakeActor` calls.
    fn run_click_case(
        h: Arc<Hub>,
        ui_src: String,
        slot: &'static str,
        data: Map<String, Value>,
        session_row: Option<Value>,
        before_click: Option<Box<dyn FnOnce(&Arc<Hub>) + Send>>,
    ) -> Vec<UiCall> {
        let (client, server) = mem_pair();
        let actor_calls: Arc<parking_lot::Mutex<Vec<UiCall>>> = Arc::new(Default::default());
        let (sync_tx, sync_rx) = std::sync::mpsc::channel();
        let calls_mount = actor_calls.clone();
        let hub_mount = h.clone();
        let handle = serve_conn(
            Box::new(server),
            move |s| {
                let tx_resize = sync_tx.clone();
                s.on_resize(move |_, _| {
                    let _ = tx_resize.send(());
                });
                struct SharedActor(Arc<parking_lot::Mutex<Vec<UiCall>>>);
                impl SharedActor {
                    fn rec(&self, name: impl Into<String>, arg: impl Into<String>) {
                        self.0.lock().push(UiCall {
                            name: name.into(),
                            arg: arg.into(),
                        });
                    }
                }
                impl UiActor for SharedActor {
                    fn ui_open_session(&self, a: &Arc<Agent>) { self.rec("open_session", a.meta().title); }
                    fn ui_new_session(&self) { self.rec("new_session", ""); }
                    fn ui_focus_input(&self) { self.rec("focus_input", ""); }
                    fn ui_open_palette(&self) { self.rec("open_palette", ""); }
                    fn ui_next_waiting(&self) { self.rec("next_waiting", ""); }
                    fn ui_show_wall(&self) { self.rec("show_board", ""); }
                    fn ui_open_settings(&self) { self.rec("open_settings", ""); }
                    fn ui_answer(&self, a: &Arc<Agent>, allow: bool, always: bool) {
                        self.rec(format!("answer allow={allow} always={always}"), a.meta().title);
                    }
                    fn ui_interrupt(&self, a: &Arc<Agent>) { self.rec("interrupt", a.meta().title); }
                    fn ui_filter_goal(&self, goal: &str) { self.rec("filter_goal", goal); }
                    fn ui_clear_filter(&self) { self.rec("clear_filter", ""); }
                    fn ui_stop_session(&self, a: &Arc<Agent>) { self.rec("stop_session", a.meta().title); }
                    fn ui_remove_session(&self, a: &Arc<Agent>) { self.rec("remove_session", a.meta().title); }
                    fn ui_mark_goal_done(&self, goal: &str) { self.rec("mark_goal_done", goal); }
                    fn ui_open_archive(&self) { self.rec("open_archive", ""); }
                    fn ui_run_command(&self, name: &str) { self.rec("run_command", name); }
                }

                let ui = ui_parse(&ui_src);
                let node_def = ui
                    .slots
                    .as_ref()
                    .and_then(|sl| sl.get(slot))
                    .and_then(|o| o.as_ref());
                let v = View::new(Some(s.clone()), hub_mount.clone(), false);
                let mut vb = v.borrow_mut();
                render_ui(
                    Some(&mut vb),
                    Rc::new(SharedActor(calls_mount.clone())),
                    node_def,
                    &data,
                    session_row.clone(),
                )
                .unwrap()
            },
            &Options::default(),
            "vw=1400&vh=900",
        );

        // Read mount message and locate the clickable node id + event name.
        let (target_id, ev_name, ev_val) = loop {
            let raw = client.read_message().expect("mount message");
            let msg: Value = serde_json::from_slice(&raw).unwrap();
            if msg.get("t").and_then(|v| v.as_str()) == Some("mount") {
                let root = &msg["root"];
                fn find_clickable(n: &Value) -> Option<(i64, &'static str, Value)> {
                    let id = n["id"].as_i64()?;
                    let typ = n["type"].as_str()?;
                    let on = n["p"].get("on").and_then(|v| v.as_array());
                    if let Some(arr) = on {
                        if arr.iter().any(|x| x.as_str() == Some("click")) {
                            return Some((id, "click", Value::Null));
                        }
                        if arr.iter().any(|x| x.as_str() == Some("pick")) {
                            return Some((id, "pick", serde_json::json!({"x": 1.0, "y": 1.0})));
                        }
                    }
                    if typ == "glass" {
                        return Some((id, "pick", serde_json::json!({"x": 1.0, "y": 1.0})));
                    }
                    if let Some(kids) = n.get("kids").and_then(|v| v.as_array()) {
                        for k in kids {
                            if let Some(found) = find_clickable(k) {
                                return Some(found);
                            }
                        }
                    }
                    None
                }
                break find_clickable(root).expect("clickable node in mount tree");
            }
        };

        if let Some(f) = before_click {
            f(&h);
        }

        let ev = serde_json::json!({
            "t": "ev",
            "id": target_id,
            "ev": ev_name,
            "value": ev_val,
            "seq": 100
        });
        client.write_message(ev.to_string().as_bytes()).unwrap();
        // Send a FIFO barrier event on the same connection so we know the click/pick ran.
        let barrier = serde_json::json!({
            "t": "ev",
            "id": 0,
            "ev": "resize",
            "value": {"w": 1401.0, "h": 900.0},
            "seq": 101
        });
        client.write_message(barrier.to_string().as_bytes()).unwrap();
        sync_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        handle.close();
        client.close();
        let out = actor_calls.lock().clone();
        out
    }

    #[test]
    fn ui_render_every_node_type_and_prop() {
        let w = fixture();
        let ui = ui_parse(
            r##"{"name": "Guide", "slots": {"header": {
              "type": "vstack", "props": {"pad": 8, "gap": 4, "align": "stretch", "bg": "$panel", "width": 600},
              "kids": [
                {"type": "panel", "props": {"height": 40, "bg": "#336699", "border": "$accent", "borderWidth": 2, "radius": 6, "anchor": "top"},
                 "kids": [{"type": "label", "text": "Don't Panic", "props": {"fontSize": 18, "weight": 700, "mono": true, "color": "$stNeed", "anchor": "center", "tip": "{{totals.need}} need you"}}]},
                {"type": "hstack", "props": {"fill": 1, "gap": "{{view.columns}}"}, "kids": [
                  {"type": "richtext", "text": "Spent ${{totals.spent}}"},
                  {"type": "button", "text": "New"},
                  {"type": "progress", "props": {"value": 0.42, "width": 80}},
                  {"type": "image", "props": {"src": "data:image/png;base64,QUJD", "width": 16, "height": 16}}
                ]},
                {"type": "grid", "props": {"columns": "{{view.columns}}", "gap": 6},
                 "kids": [{"type": "label", "each": "sessions", "as": "row", "text": "{{row.key}}. {{row.title}}"}]},
                {"type": "scroll", "props": {"height": 120, "pad": 3, "gap": 2}, "kids": [{"type": "label", "text": "Mostly harmless"}]},
                {"type": "glass", "props": {"height": 10}}
              ]}}}"##,
        );
        let root = w.render(&ui, "header", None);
        assert_eq!(root.prop_f64("padding"), Some(8.0));
        assert_eq!(root.prop_f64("spacing"), Some(4.0));
        assert_eq!(root.prop_str("align").as_deref(), Some("stretch"));
        assert_eq!(root.prop_str("bg").as_deref(), Some("$panel"));
        assert_eq!(root.prop_f64("width"), Some(600.0));

        let kids = root.children();
        let types: Vec<WireType> = kids.iter().map(|k| k.node_type()).collect();
        assert_eq!(
            types,
            vec![
                WireType::Panel,
                WireType::HStack,
                WireType::Grid,
                WireType::Scroll,
                WireType::Glass
            ]
        );
        let (pnl, row, grd, scr, gls) = (&kids[0], &kids[1], &kids[2], &kids[3], &kids[4]);
        let lbl = &pnl.children()[0];
        assert_eq!(pnl.prop_f64("height"), Some(40.0));
        assert_eq!(pnl.prop_str("bg").as_deref(), Some("#336699"));
        assert_eq!(pnl.prop_str("borderColor").as_deref(), Some("$accent"));
        assert_eq!(pnl.prop_f64("borderWidth"), Some(2.0));
        assert_eq!(pnl.prop_f64("radius"), Some(6.0));
        assert_eq!(lbl.prop_str("text").as_deref(), Some("Don't Panic"));
        assert_eq!(lbl.prop_f64("size"), Some(18.0));
        assert_eq!(lbl.prop_i64("weight"), Some(700));
        assert_eq!(lbl.prop_bool("mono"), Some(true));
        assert_eq!(lbl.prop_str("color").as_deref(), Some("$stNeed"));
        assert_eq!(lbl.prop_str("tip").as_deref(), Some("1 need you"));
        assert_eq!(row.prop_f64("spacing"), Some(3.0));
        assert_eq!(grd.prop_f64("colGap"), Some(6.0));
        assert_eq!(grd.prop_f64("rowGap"), Some(6.0));
        assert_eq!(gls.prop_f64("height"), Some(10.0));

        let la = lbl.prop("anchors");
        assert_eq!(la["centerX"].as_f64(), Some(0.0));
        assert_eq!(la["centerY"].as_f64(), Some(0.0));
        let pa = pnl.prop("anchors");
        assert_eq!(pa["left"].as_f64(), Some(0.0));
        assert_eq!(pa["right"].as_f64(), Some(0.0));
        assert_eq!(pa["top"].as_f64(), Some(0.0));
        let st = row.prop("stack");
        assert_eq!(st["kind"].as_str(), Some("fill"));
        assert_eq!(st["weight"].as_f64(), Some(1.0));

        let rk = row.children();
        assert_eq!(rk[0].spans().unwrap()[0].text, "Spent $4.20");
        assert_eq!(rk[1].prop_str("label").as_deref(), Some("New"));
        assert_eq!(rk[2].prop_f64("value"), Some(0.42));
        assert_eq!(rk[2].prop_f64("width"), Some(80.0));
        assert_eq!(
            rk[3].prop_str("src").as_deref(),
            Some("data:image/png;base64,QUJD")
        );
        assert_eq!(rk[3].prop_f64("height"), Some(16.0));

        assert_eq!(grd.prop("columns").as_array().unwrap().len(), 3);
        assert_eq!(
            ui_texts(grd),
            vec![
                "1. Arthur Dent",
                "2. Ford Prefect",
                "3. Zaphod Beeblebrox",
                "4. Marvin",
                "5. Trillian"
            ]
        );

        let inner = &scr.children()[0];
        assert_eq!(inner.node_type(), WireType::VStack);
        assert_eq!(inner.prop_f64("padding"), Some(3.0));
        assert_eq!(inner.prop_f64("spacing"), Some(2.0));
        assert_eq!(scr.prop_f64("height"), Some(120.0));
        assert_eq!(ui_texts(inner), vec!["Mostly harmless"]);
    }

    #[test]
    fn ui_render_every_action_reaches_the_actor() {
        let cases = [
            ("open_session", r#""session": "{{s.id}}""#, UiCall { name: "open_session".into(), arg: "Arthur Dent".into() }),
            ("new_session", "", UiCall { name: "new_session".into(), arg: "".into() }),
            ("focus_input", "", UiCall { name: "focus_input".into(), arg: "".into() }),
            ("open_palette", "", UiCall { name: "open_palette".into(), arg: "".into() }),
            ("next_waiting", "", UiCall { name: "next_waiting".into(), arg: "".into() }),
            ("show_board", "", UiCall { name: "show_board".into(), arg: "".into() }),
            ("open_settings", "", UiCall { name: "open_settings".into(), arg: "".into() }),
            ("allow", r#""session": "{{s.id}}""#, UiCall { name: "answer allow=true always=false".into(), arg: "Arthur Dent".into() }),
            ("deny", r#""session": "{{s.id}}""#, UiCall { name: "answer allow=false always=false".into(), arg: "Arthur Dent".into() }),
            ("always", r#""session": "{{s.id}}""#, UiCall { name: "answer allow=true always=true".into(), arg: "Arthur Dent".into() }),
            ("interrupt", r#""session": "{{s.id}}""#, UiCall { name: "interrupt".into(), arg: "Arthur Dent".into() }),
            ("filter_goal", r#""goal": "{{s.goal}}""#, UiCall { name: "filter_goal".into(), arg: "Find the Question".into() }),
            ("clear_filter", "", UiCall { name: "clear_filter".into(), arg: "".into() }),
            ("stop_session", r#""session": "{{s.id}}""#, UiCall { name: "stop_session".into(), arg: "Arthur Dent".into() }),
            ("remove_session", r#""session": "{{s.id}}""#, UiCall { name: "remove_session".into(), arg: "Arthur Dent".into() }),
            ("mark_goal_done", r#""goal": "{{s.goal}}""#, UiCall { name: "mark_goal_done".into(), arg: "Find the Question".into() }),
            ("open_archive", "", UiCall { name: "open_archive".into(), arg: "".into() }),
            ("run_command", r#""command": "standup""#, UiCall { name: "run_command".into(), arg: "standup".into() }),
        ];
        assert_eq!(cases.len(), uiscript::ACTIONS.len());
        let w = fixture();
        let data = w.data();
        let arthur_row = w.row(&w.arthur);
        for typ in ["button", "label", "panel", "glass", "hstack"] {
            for (action, arg, want) in &cases {
                let mut click = format!(r#"{{"action": "{action}""#);
                if !arg.is_empty() {
                    click.push_str(", ");
                    click.push_str(arg);
                }
                click.push('}');
                let text = if uiscript::TEXT_TYPES.contains_key(typ) {
                    r#""text": "Go", "#
                } else {
                    ""
                };
                let src = format!(
                    r#"{{"name": "Guide", "slots": {{"tile": {{"type": "{typ}", {text}"props": {{"height": 20}}, "onClick": {click}}}}}}}"#
                );
                let got = run_click_case(
                    w.h.clone(),
                    src,
                    "tile",
                    data.clone(),
                    Some(arthur_row.clone()),
                    None,
                );
                assert_eq!(got, vec![want.clone()], "{typ}/{action}");
            }
        }
    }

    #[test]
    fn ui_render_a_session_action_for_a_gone_session_does_nothing() {
        let w = fixture();
        let data = w.data();
        let arthur_row = w.row(&w.arthur);
        let ford = w.ford.clone();
        let src = r#"{"name": "Guide", "slots": {"tile": {"type": "button", "text": "Allow", "onClick": {"action": "allow", "session": "{{s.id}}"}}}}"#.to_string();
        let got = run_click_case(
            w.h.clone(),
            src,
            "tile",
            data,
            Some(arthur_row),
            Some(Box::new(move |h| {
                h.mu.lock().agents = vec![ford];
            })),
        );
        assert!(got.is_empty(), "clicking for a removed session called {got:?}");
    }

    #[test]
    fn ui_render_caps_the_slot_at_2000_nodes() {
        let ui = ui_parse(
            r#"{"name": "Guide", "slots": {"board": {
              "type": "vstack", "kids": [{"type": "hstack", "each": "sessions", "as": "a",
                "kids": [{"type": "label", "each": "sessions", "as": "b", "text": "{{a.title}} meets {{b.title}}"}]}]}}}"#,
        );
        for (sessions, ok) in [(44usize, true), (45, false)] {
            let w = fixture();
            w.h.mu.lock().agents.clear();
            for i in 0..sessions {
                let a = wall_session(
                    &w.h,
                    Meta {
                        title: format!("Golgafrinchan {i}"),
                        cwd: "/ark-b".into(),
                        ..Default::default()
                    },
                );
                a.mu.lock().state = State::Done;
            }
            let node_def = ui.slots.as_ref().unwrap()["board"].as_ref();
            let mut vb = w.v.borrow_mut();
            let res = render_ui(Some(&mut vb), w.act.clone(), node_def, &w.data(), None);
            if ok {
                let n = res.unwrap();
                let mut total = 0usize;
                ui_walk(&n, &mut |_| total += 1);
                assert_eq!(total, 1 + sessions + sessions * sessions);
            } else {
                let err = res.unwrap_err().to_string();
                assert!(
                    err.contains("more than 2000 nodes"),
                    "{sessions} sessions: err {err}"
                );
            }
        }
    }

    #[test]
    fn ui_render_the_cap_counts_component_nodes() {
        let w = fixture();
        let ui = ui_parse(
            r#"{"name": "Guide", "slots": {"board": {"type": "vstack", "kids": [
              {"type": "vstack", "each": "sessions", "as": "a", "kids": [
                {"type": "vstack", "each": "sessions", "as": "b", "kids": [
                  {"type": "vstack", "each": "sessions", "as": "c", "kids": [{"type": "sb.tile", "props": {"session": "{{c.id}}"}}]}]}]}]}}}"#,
        );
        let node_def = ui.slots.as_ref().unwrap()["board"].as_ref();
        let mut vb = w.v.borrow_mut();
        let err = render_ui(Some(&mut vb), w.act.clone(), node_def, &w.data(), None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("more than 2000 nodes"), "125 tiles: err {err}");
    }

    #[test]
    fn ui_render_recovers_a_panic_as_an_error() {
        let w = fixture();
        let ui = ui_parse(
            r#"{"name": "Guide", "slots": {"header": {"type": "hstack", "kids": [{"type": "sb.limits"}]}}}"#,
        );
        let node_def = ui.slots.as_ref().unwrap()["header"].as_ref();
        let err = render_ui(None, w.act.clone(), node_def, &w.data(), None)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("failed while rendering"),
            "render with no view: err {err}"
        );
    }

    #[test]
    fn ui_render_errors() {
        let w = fixture();
        let cases: Vec<(&str, Option<uiscript::Node>, &str)> = vec![
            (
                "unknown type",
                Some(uiscript::Node {
                    r#type: "terminal".into(),
                    ..Default::default()
                }),
                r#"unknown node type "terminal""#,
            ),
            (
                "unknown session",
                Some(uiscript::Node {
                    r#type: "sb.tile".into(),
                    props: BTreeMap::from([("session".into(), Value::String("Agrajag".into()))]),
                    ..Default::default()
                }),
                r#"no session "Agrajag""#,
            ),
            (
                "kids on a label",
                Some(uiscript::Node {
                    r#type: "label".into(),
                    kids: vec![Some(uiscript::Node {
                        r#type: "label".into(),
                        ..Default::default()
                    })],
                    ..Default::default()
                }),
                "label cannot hold kids",
            ),
            (
                "bad colour",
                Some(uiscript::Node {
                    r#type: "panel".into(),
                    props: BTreeMap::from([("bg".into(), Value::String("red".into()))]),
                    ..Default::default()
                }),
                "not a theme token",
            ),
            (
                "compare text with <",
                Some(uiscript::Node {
                    r#type: "label".into(),
                    r#if: "s.title < 3".into(),
                    ..Default::default()
                }),
                "compares numbers only",
            ),
            ("empty slot", None, "the slot is empty"),
        ];
        let data = w.data();
        let row = w.row(&w.arthur);
        for (name, node, want) in cases {
            let mut vb = w.v.borrow_mut();
            let err = render_ui(
                Some(&mut vb),
                w.act.clone(),
                node.as_ref(),
                &data,
                Some(row.clone()),
            )
            .unwrap_err()
            .to_string();
            assert!(err.contains(want), "{name}: err {err:?}, want {want:?}");
        }
    }

    #[test]
    fn ui_render_a_slot_whose_root_is_filtered_out_is_empty() {
        let w = fixture();
        let ui = ui_parse(
            r#"{"name": "Guide", "slots": {
              "railRow": {"type": "label", "if": "s.cost > 100", "text": "{{s.title}}"},
              "board": {"type": "label", "each": "groups.need", "as": "n", "text": "{{n.title}}"}}}"#,
        );
        let n = w.render(&ui, "railRow", Some(w.row(&w.arthur)));
        assert_eq!(n.node_type(), WireType::Panel);
        assert!(n.children().is_empty());

        let slarti = wall_session(
            &w.h,
            Meta {
                title: "Slartibartfast".into(),
                cwd: "/magrathea".into(),
                ..Default::default()
            },
        );
        slarti.mu.lock().state = State::NeedsYou;
        let got = ui_texts(&w.render(&ui, "board", None));
        assert_eq!(got, vec!["Arthur Dent", "Slartibartfast"]);
    }
}
