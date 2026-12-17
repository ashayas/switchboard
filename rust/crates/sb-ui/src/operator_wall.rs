//! Port of operator_wall.go: operators on the wall (name tags on tiles, the "@name" route
//! from the command bar, the bar's operator picker, Send to operator, and focus memory view).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use caution::{
    button, dialog, glass, hstack, label, panel, px, scroll, select, textarea, vstack, Align, Node,
    TextOpts, A,
};
use sb_core::{Agent, Operator, Settings};

use crate::icons::{find_operator, operator_glyph, operator_ink, IC_LAYERS, IC_SEND};
use crate::measure::{icon, text_w};
use crate::tile::{one_line, Tile};
use crate::view::{clip, fill, value_of, OpSlot, View};
use crate::wall::PaletteItem;

pub const MEM_ROW_H: f64 = 22.0;

/// Port of Go `runAsMessage` (handoff.go).
pub fn run_as_message(operator: &str, source: &str, text: &str) -> String {
    let tag = if source.is_empty() {
        format!("[run as {operator}]")
    } else {
        format!("[run as {operator}, hand off from {source}]")
    };
    format!("{tag} {text}").trim().to_string()
}

/// Port of Go `operatorKey(set, id)`.
pub fn operator_key(set: &Settings, id: &str) -> Option<(Operator, String)> {
    let o = find_operator(set, id)?.clone();
    let key = format!("{}|{}|{}|{}", o.id, o.name, o.icon, operator_ink(&o));
    Some((o, key))
}

/// Port of Go `operatorMark(o, size)`.
pub fn operator_mark(o: &Operator, size: f64) -> Node {
    icon(operator_glyph(o), size, operator_ink(o))
}

/// Port of Go `(v *View) operatorName(o, size, clipAt)` without requiring `&View`.
pub fn operator_name_node(
    s: Option<&caution::Session>,
    o: &Operator,
    size: f64,
    clip_at: usize,
    open: impl Fn() + 'static,
) -> Node {
    let name = clip(&o.name, clip_at);
    let w = if let Some(s) = s {
        s.measure_text(
            &name,
            size,
            &TextOpts {
                weight: 600,
                ..Default::default()
            },
        )
        .0
    } else {
        text_w(&name, size, false)
    };
    panel().w(w + 1.0).h(size + 6.0).kids([
        label(&name)
            .font_size(size)
            .weight(600)
            .color(operator_ink(o))
            .anchor(A {
                left: px(0.0),
                center_y: px(0.0),
                ..A::default()
            }),
        glass()
            .anchor(fill())
            .tip(format!("Open {}'s page", o.name))
            .on_pick(move |_, _, _| open()),
    ])
}

/// Port of Go `(s *opSlot) show(v, id)` without requiring `&View` (usable while `View` is mutably borrowed).
pub fn op_slot_show_with(
    slot: &mut OpSlot,
    set: &Settings,
    s: Option<&caution::Session>,
    id: &str,
    open_op: impl Fn(String) + 'static,
) {
    let (op, key) = match operator_key(set, id) {
        Some((o, k)) => (Some(o), k),
        None => (None, String::new()),
    };
    if key == slot.key {
        return;
    }
    slot.key = key;
    slot.box_.clear();
    if let Some(o) = op {
        let oid = o.id.clone();
        slot.box_.kids([
            panel().w(slot.size / 2.0),
            operator_name_node(s, &o, slot.size, slot.clip, move || open_op(oid.clone())),
        ]);
    }
}

/// Port of Go `(s *opSlot) show(v, id)`.
pub fn op_slot_show(slot: &mut OpSlot, v: &View, id: &str) {
    let me = v.weak();
    op_slot_show_with(slot, &v.set, v.s.as_ref(), id, move |oid| {
        if let Some(vr) = me.upgrade() {
            vr.borrow_mut().open_operator_page(&oid);
        }
    });
}

/// Port of Go `(s *opSlot) after(title)`.
pub fn op_slot_after(slot: &OpSlot, title: Node) -> Node {
    hstack().align(Align::Center).kids([title, slot.box_.clone()])
}

/// Port of Go `equalFold` (simple Unicode case folding).
pub fn equal_fold(a: &str, b: &str) -> bool {
    let mut ai = a.chars();
    let mut bi = b.chars();
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) => {
                if x != y
                    && !x.to_lowercase().eq(y.to_lowercase())
                    && !x.to_uppercase().eq(y.to_uppercase())
                {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// Port of Go `atOperator(text, ops)`: a message starting with `@Name` (case-insensitive,
/// longest name wins, followed by end, whitespace, `,` or `:`) targets that operator.
pub fn at_operator(text: &str, ops: &[Operator]) -> Option<(Operator, String)> {
    at_operator_by(text, ops, |o| o.name.as_str()).map(|(o, rest)| (o.clone(), rest))
}

/// Generic version of `at_operator` for tests and slices with custom operator types.
pub fn at_operator_by<'a, O>(
    text: &str,
    ops: &'a [O],
    name_of: impl Fn(&O) -> &str,
) -> Option<(&'a O, String)> {
    let t = text.trim_start_matches(char::is_whitespace);
    let t = t.strip_prefix('@')?;
    let mut longest: Option<(&'a O, usize)> = None;
    for o in ops {
        let name = name_of(o).trim();
        let n = name.len();
        if name.is_empty() || longest.is_some_and(|(_, l)| n <= l) || t.len() < n {
            continue;
        }
        if !t.is_char_boundary(n) || !equal_fold(&t[..n], name) {
            continue;
        }
        let rest = &t.as_bytes()[n..];
        if let Some(&c) = rest.first() {
            if !(c as char).is_whitespace() && c != b',' && c != b':' {
                continue;
            }
        }
        longest = Some((o, n));
    }
    let (o, n) = longest?;
    Some((o, t[n..].trim_start_matches([',', ':']).trim().to_string()))
}

/// Port of Go `mentionToken` (mention.go).
pub fn mention_token(value: &str, caret: i32) -> Option<(usize, String)> {
    let r: Vec<char> = value.chars().collect();
    let c = if caret < 0 || (caret as usize) > r.len() {
        r.len()
    } else {
        caret as usize
    };
    let mut i = c;
    while i > 0 && !r[i - 1].is_whitespace() {
        i -= 1;
    }
    if i == c || r[i] != '@' {
        return None;
    }
    let query: String = r[i + 1..c].iter().collect();
    Some((i, query))
}

/// Port of Go `insertMention` (mention.go).
pub fn insert_mention(value: &str, caret: i32, path: &str) -> String {
    let Some((start, _)) = mention_token(value, caret) else {
        return value.to_string();
    };
    let r: Vec<char> = value.chars().collect();
    let c = if caret < 0 || (caret as usize) > r.len() {
        r.len()
    } else {
        caret as usize
    };
    let head: String = r[..start].iter().collect();
    let tail: String = r[c..].iter().collect();
    format!("{head}@{path} {}", tail.trim_start_matches(' '))
}

/// Port of Go `stepIndex` (mention.go).
pub fn step_index(hi: usize, d: i32, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    ((hi as isize + d as isize).rem_euclid(len as isize)) as usize
}

/// Port of Go barPicker height for `n` hits.
pub fn picker_h(n: usize) -> f64 {
    n.min(6) as f64 * 28.0 + 9.0
}

/// Port of Go `entryWhere` (operator_memory_tool.go).
pub fn entry_where(e: &sb_opmem::Entry) -> &str {
    if e.scope == sb_opmem::REPO {
        &e.repo
    } else {
        sb_opmem::GENERAL
    }
}

/// Port of Go `operatorsHome` + `operatorStore` (operator.go).
pub fn operator_store(id: &str) -> sb_opmem::Store {
    let base = sb_platform::data_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("switchboard")
        .join("operators")
        .join(id);
    sb_opmem::open(base)
}

/// Port of Go `barPicker` (operator_wall.go).
pub struct BarPicker {
    pub panel: Node,
    pub list: Node,
    pub value: String,
    pub items: Vec<Operator>,
    pub rows: Vec<Node>,
    pub hi: usize,
}

impl BarPicker {
    /// Port of Go `newBarPicker(v)`.
    pub fn new(v: &mut View) -> Rc<RefCell<Self>> {
        let list = vstack()
            .gap(0.0)
            .pad(4.0)
            .align(Align::Stretch)
            .no_fade()
            .anchor(A {
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                ..A::default()
            });
        let pnl = panel()
            .dock(caution::Dock::Bottom)
            .h(0.0)
            .bg("$panel")
            .clips()
            .kids([
                panel().h(1.0).bg("$edgeSoft").anchor(A {
                    left: px(0.0),
                    right: px(0.0),
                    top: px(0.0),
                    ..A::default()
                }),
                scroll().no_fade().anchor(fill()).kids([list.clone()]),
            ]);

        let p = v.bar_pick.set(BarPicker {
            panel: pnl,
            list,
            value: String::new(),
            items: Vec::new(),
            rows: Vec::new(),
            hi: 0,
        });

        if let Some(cmd) = v.cmd.clone() {
            let p_nav = Rc::downgrade(&p);
            let p_dismiss = Rc::downgrade(&p);
            let p_tab = Rc::downgrade(&p);
            let me_dismiss = v.weak();
            let me_tab = v.weak();
            cmd.nav_keys(false)
                .on_nav(move |d| {
                    if let Some(p) = p_nav.upgrade() {
                        p.borrow_mut().nav(d);
                    }
                })
                .on_dismiss(move || {
                    if let (Some(p), Some(v)) = (p_dismiss.upgrade(), me_dismiss.upgrade()) {
                        p.borrow_mut().show(&v.borrow(), Vec::new());
                    }
                })
                .on_tab(move |shift, value, caret| {
                    if let (Some(p), Some(v)) = (p_tab.upgrade(), me_tab.upgrade()) {
                        return p.borrow_mut().tab(&v.borrow(), shift, value, caret);
                    }
                    false
                });
        }
        p
    }

    pub fn input(&mut self, v: &View, value: &str) {
        self.value = value.to_string();
        let Some((_, q)) = mention_token(value, -1) else {
            self.show(v, Vec::new());
            return;
        };
        let ql = q.to_lowercase();
        let hits: Vec<Operator> = v
            .set
            .operators
            .iter()
            .filter(|o| o.name.to_lowercase().starts_with(&ql))
            .cloned()
            .collect();
        self.show(v, hits);
    }

    pub fn show(&mut self, v: &View, items: Vec<Operator>) {
        self.items = items;
        self.rows.clear();
        self.hi = 0;
        self.list.clear();
        if let Some(cmd) = &v.cmd {
            cmd.nav_keys(!self.items.is_empty());
        }
        if self.items.is_empty() {
            self.panel.h(0.0);
            return;
        }
        let me = v.weak();
        for (i, o) in self.items.iter().enumerate() {
            let op_clone = o.clone();
            let me_pick = me.clone();
            let row = panel().h(28.0).radius(6.0).no_fade().kids([
                hstack()
                    .gap(10.0)
                    .align(Align::Center)
                    .anchor(A {
                        left: px(12.0),
                        right: px(12.0),
                        center_y: px(0.0),
                        ..A::default()
                    })
                    .kids([
                        v.operator_tag(o, 13.0, 24),
                        label(one_line(&o.specialty))
                            .font_size(12.0)
                            .color("$inkFaint")
                            .clips()
                            .fill(1.0),
                    ]),
                glass()
                    .hover_fill("$hover")
                    .anchor(fill())
                    .on_pick(move |_, _, _| {
                        if let Some(v_rc) = me_pick.upgrade() {
                            let v = v_rc.borrow();
                            if let Some(p) = v.bar_pick.get::<BarPicker>() {
                                p.borrow_mut().pick(&v, &op_clone, -1);
                            }
                        }
                    }),
            ]);
            if i == 0 {
                row.bg("$control");
            }
            self.list.add(row.clone());
            self.rows.push(row);
        }
        self.panel.h(picker_h(self.items.len()));
    }

    pub fn nav(&mut self, d: i32) {
        if self.rows.is_empty() {
            return;
        }
        self.rows[self.hi].bg("");
        self.hi = step_index(self.hi, d, self.rows.len());
        self.rows[self.hi].bg("$control").reveal();
    }

    pub fn pick(&mut self, v: &View, o: &Operator, caret: i32) {
        let val = insert_mention(&self.value, caret, &o.name);
        self.value = val.clone();
        if let Some(cmd) = &v.cmd {
            cmd.set_value_now(val);
            cmd.focus();
        }
        self.show(v, Vec::new());
        v.keep_bar_draft_wall();
    }

    pub fn tab(&mut self, v: &View, _shift: bool, value: &str, caret: i32) -> bool {
        self.value = value.to_string();
        if self.items.is_empty() {
            return false;
        }
        if mention_token(value, caret).is_none() {
            return false;
        }
        let chosen = self.items[self.hi].clone();
        self.pick(v, &chosen, caret);
        true
    }

    pub fn open(&self, value: &str) -> bool {
        if self.items.is_empty() {
            return false;
        }
        let Some((_, q)) = mention_token(value, -1) else {
            return false;
        };
        let already_complete =
            self.items.len() == 1 && equal_fold(&self.items[0].name, &q);
        !already_complete
    }
}

/// Builds the operator memory header + rows into `mem` (port of Go `(f *focusView) showMemory`).
/// Usable from `focus.rs` without duplicating layout/strings.
pub fn build_operator_memory(
    v: &View,
    mem: &Node,
    o: &Operator,
    list: &[sb_opmem::Entry],
    open: bool,
    on_toggle: impl Fn() + 'static,
) {
    mem.clear();
    if list.is_empty() {
        mem.h(0.0);
        return;
    }
    let (toggle, tip) = if open {
        ("Hide".to_string(), "Hide the list".to_string())
    } else {
        (
            "Show".to_string(),
            format!("Show what {} saved from this session", o.name),
        )
    };
    let id = o.id.clone();
    let link = format!("Open {}'s page", o.name);
    let open_op = v.cb(move |v| v.open_operator_page(&id));
    let head = panel().h(30.0).kids([
        hstack()
            .gap(8.0)
            .align(Align::Center)
            .anchor(A {
                left: px(0.0),
                right: px(0.0),
                center_y: px(0.0),
                ..A::default()
            })
            .kids([
                icon(IC_LAYERS, 12.0, "$inkFaint"),
                label("Memory written here")
                    .font_size(12.0)
                    .weight(600)
                    .color("$inkDim"),
                label(list.len().to_string())
                    .font_size(12.0)
                    .mono()
                    .color("$inkFaint"),
                label(toggle).font_size(12.0).color("$inkFaint"),
            ]),
        glass()
            .hover_fill("$hover")
            .radius(6.0)
            .anchor(A {
                left: px(-8.0),
                right: px(-8.0),
                top: px(3.0),
                bottom: px(3.0),
                ..A::default()
            })
            .tip(tip)
            .on_pick(move |_, _, _| on_toggle()),
        panel()
            .h(20.0)
            .w(text_w(&link, 12.0, false) + 8.0)
            .anchor(A {
                right: px(-4.0),
                center_y: px(0.0),
                ..A::default()
            })
            .kids([
                label(&link)
                    .font_size(12.0)
                    .color("$accent")
                    .anchor(A {
                        right: px(4.0),
                        center_y: px(0.0),
                        ..A::default()
                    }),
                glass()
                    .hover_fill("$hover")
                    .radius(4.0)
                    .anchor(fill())
                    .tip(format!("See everything {} remembers", o.name))
                    .on_pick(move |_, _, _| open_op()),
            ]),
    ]);
    let bx = vstack()
        .gap(0.0)
        .align(Align::Stretch)
        .anchor(A {
            left: px(24.0),
            right: px(24.0),
            top: px(0.0),
            ..A::default()
        })
        .kids([head]);
    let mut h = 31.0;
    if open {
        for e in list {
            bx.add(
                hstack()
                    .gap(10.0)
                    .align(Align::Center)
                    .h(MEM_ROW_H)
                    .kids([
                        label(clip(entry_where(e), 28))
                            .font_size(11.0)
                            .mono()
                            .color("$inkFaint"),
                        label(one_line(&e.body))
                            .font_size(12.0)
                            .color("$ink")
                            .clips()
                            .fill(1.0)
                            .tip(&e.body),
                    ]),
            );
            h += MEM_ROW_H;
        }
        h = (h + 6.0).min(31.0 + 6.0 * MEM_ROW_H + 6.0);
    }
    mem.h(h)
        .kids([scroll().no_fade().anchor(fill()).kids([bx])]);
}

impl View {
    /// Opens an operator's page (port of Go `openOperator`).
    pub fn open_operator_page(&mut self, id: &str) {
        self.open_operator(id);
    }

    /// Saves the dispatcher bar draft (port of Go `keepBarDraft`).
    pub fn keep_bar_draft_wall(&self) {
        if let Some(cmd) = &self.cmd {
            let text = value_of(cmd);
            let imgs = self
                .hooks
                .focus
                .as_ref()
                .map(|h| h.cmd_tray_imgs(self))
                .unwrap_or_default();
            self.hub.set_bar_draft(sb_core::Draft {
                text,
                images: imgs,
            });
        }
    }

    /// Port of Go `(v *View) operatorName(o, size, clipAt)`.
    pub fn operator_name(&self, o: &Operator, size: f64, clip_at: usize) -> Node {
        let id = o.id.clone();
        let open = self.cb(move |v| v.open_operator_page(&id));
        operator_name_node(self.s.as_ref(), o, size, clip_at, open)
    }

    /// Port of Go `(v *View) operatorTag(o, size, clipAt)`.
    pub fn operator_tag(&self, o: &Operator, size: f64, clip_at: usize) -> Node {
        hstack()
            .gap(5.0)
            .align(Align::Center)
            .kids([operator_mark(o, size), self.operator_name(o, size, clip_at)])
    }

    /// Port of Go `(v *View) syncOperatorUI()`.
    pub fn sync_operator_ui(&mut self) {
        let tiles: Vec<Rc<RefCell<Tile>>> = self.tiles.values::<Tile>();
        for t_rc in &tiles {
            let (a_uid, snap) = {
                let mut t = t_rc.borrow_mut();
                let op_id = t.snap.meta.operator.clone();
                op_slot_show(&mut t.op, self, &op_id);
                op_slot_show(&mut t.mini_op, self, &op_id);
                let snap = t.snap.clone();
                t.show_agent(self, &snap);
                (t.a.uid, snap)
            };
            if let Some(mut r) = self.rows.remove(&a_uid) {
                op_slot_show(&mut r.op, self, &snap.meta.operator);
                let (glyph, ink) = crate::icons::session_glyph(&self.set, &snap.meta, "$inkFaint");
                r.agent.set_text(glyph).set_color(ink);
                self.rows.insert(a_uid, r);
            }
        }
        if let Some(fv) = self.focus.get::<crate::focus::FocusView>() {
            let mut f = fv.borrow_mut();
            if !Arc::ptr_eq(&f.agent, &self.hub.dispatcher) {
                let s = f.agent.snapshot();
                let open_op = f.ui.open_operator.clone();
                op_slot_show_with(
                    &mut f.op,
                    &self.set,
                    self.s.as_ref(),
                    &s.meta.operator,
                    move |id| open_op(id),
                );
                f.show_agent(&s);
                f.fit_head();
            }
        }
        let on = !self.set.operators.is_empty();
        if on != self.op_menus {
            self.op_menus = on;
            for t_rc in &tiles {
                let a = t_rc.borrow().a.clone();
                let ctx = self.session_menu(&a);
                let t = t_rc.borrow();
                t.node.context(ctx.clone());
                t.mini.context(ctx.clone());
                if let Some(r) = self.rows.get(&a.uid) {
                    r.node.context(ctx);
                }
            }
        }
        self.sync_operators();
    }

    /// Port of Go `(v *View) wallOperators() []Operator`.
    pub fn wall_operators(&self) -> Vec<Operator> {
        let mut ops = Vec::new();
        for o in &self.set.operators {
            let has = self.order.iter().any(|a| {
                self.tiles
                    .get::<Tile>(&a.uid)
                    .is_some_and(|t| t.borrow().snap.meta.operator == o.id)
            });
            if has {
                ops.push(o.clone());
            }
        }
        ops
    }

    /// Port of Go `(v *View) syncOperators()`.
    pub fn sync_operators(&mut self) {
        let ops = self.wall_operators();
        if !self.op_only.is_empty() && !ops.iter().any(|o| o.id == self.op_only) {
            self.op_only.clear();
            self.layout_wall();
        }
        let keys: Vec<String> = ops
            .iter()
            .map(|o| format!("{}\0{}", o.id, o.name))
            .collect();
        let key = keys.join("\x01");
        if key != self.op_key {
            self.op_key = key;
            self.layout_wall();
        }
    }

    /// Port of Go `(v *View) filterOperator(id)`.
    pub fn filter_operator(&mut self, id: &str) {
        if self.op_only == id {
            self.op_only.clear();
        } else {
            self.op_only = id.to_string();
        }
        self.layout_wall();
    }

    /// Port of Go `(v *View) openSession() *Agent`.
    pub fn open_session(&self) -> Option<Arc<Agent>> {
        let fa = self.hooks.focus.as_ref()?.focus_agent(self)?;
        if Arc::ptr_eq(&fa, &self.hub.dispatcher) {
            None
        } else {
            Some(fa)
        }
    }

    /// Port of Go `(v *View) openSendTo(src, opID)`.
    pub fn open_send_to(&mut self, src: Option<Arc<Agent>>, op_id: &str) {
        let ops = self.set.operators.clone();
        if ops.is_empty() {
            return;
        }
        let pick_idx = ops.iter().position(|o| o.id == op_id).unwrap_or(0);
        let pick = Rc::new(RefCell::new(pick_idx));
        let names: Vec<String> = ops.iter().map(|o| o.name.clone()).collect();
        let sel = {
            let pick = pick.clone();
            select(names, pick_idx as i32).on_select(move |i| {
                *pick.borrow_mut() = (i.max(0) as usize).min(ops.len().saturating_sub(1));
            })
        };
        let (title, hint, src_id) = if let Some(src_a) = &src {
            let m = src_a.snapshot().meta;
            (
                format!("Hand off {}", clip(&m.title, 36)),
                "Optional. Leave empty to carry on where it stopped.",
                m.id,
            )
        } else {
            (
                "Send to an operator".to_string(),
                "What should they do?",
                String::new(),
            )
        };
        let field = textarea("").rows(3).on_input(|_| {}).placeholder(hint);
        let err_l = label("").font_size(12.0).color("$stFail");
        let has_src = src.is_some();
        let ops_send = self.set.operators.clone();
        let send_cb = {
            let field = field.clone();
            let err_l = err_l.clone();
            let pick = pick.clone();
            self.cb(move |v| {
                let text = value_of(&field).trim().to_string();
                if text.is_empty() && !has_src {
                    err_l.set_text("Write what they should do.");
                    return;
                }
                let idx = *pick.borrow();
                let op_name = ops_send
                    .get(idx)
                    .map(|o| o.name.as_str())
                    .unwrap_or("");
                let msg = run_as_message(op_name, &src_id, &text);
                v.close_dialog();
                let disp = v.hub.dispatcher.clone();
                std::thread::spawn(move || disp.send_from(&msg, ""));
            })
        };
        let lbl = |s: &str| label(s).font_size(13.0).color("$inkDim");
        let close_cb = self.cb(View::close_dialog);
        let dlg = dialog(title).card_size(460.0, 280.0).kids([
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
                    lbl("Operator"),
                    sel.w(220.0),
                    lbl("Instruction"),
                    field.h(72.0),
                    err_l,
                ]),
            hstack()
                .gap(8.0)
                .anchor(A {
                    right: px(20.0),
                    bottom: px(20.0),
                    ..A::default()
                })
                .kids([
                    button("Cancel").on_click(close_cb),
                    button("Send").primary().on_click(send_cb),
                ]),
        ]);
        self.show_dialog(dlg);
        field.focus();
    }

    /// Port of Go `(v *View) operatorPaletteItems() []paletteItem`.
    pub fn operator_palette_items(&self) -> Vec<PaletteItem> {
        let src = self.open_session();
        self.set
            .operators
            .iter()
            .map(|o| {
                let id = o.id.clone();
                let src = src.clone();
                PaletteItem {
                    label: format!("Send to {}", o.name),
                    hint: String::new(),
                    glyph: IC_SEND.to_string(),
                    run: Rc::new(self.cb(move |v| v.open_send_to(src.clone(), &id))),
                    group: "Operators".to_string(),
                }
            })
            .collect()
    }

    /// Port of Go `(v *View) routeOperator(text) string`.
    pub fn route_operator(&self, text: &str) -> String {
        let Some((o, rest)) = at_operator(text, &self.set.operators) else {
            return text.to_string();
        };
        let src = self
            .open_session()
            .map(|a| a.snapshot().meta.id)
            .unwrap_or_default();
        run_as_message(&o.name, &src, &rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_at_operator() {
        let ops = vec![
            Operator {
                id: "1".into(),
                name: "Ford".into(),
                ..Default::default()
            },
            Operator {
                id: "2".into(),
                name: "Ford Prefect".into(),
                ..Default::default()
            },
            Operator {
                id: "3".into(),
                name: "Trillian".into(),
                ..Default::default()
            },
        ];
        let cases = [
            ("@Ford fix the test", "1", "fix the test", true),
            ("  @ford, fix it", "1", "fix it", true),
            ("@Ford Prefect take over", "2", "take over", true),
            ("@Trillian", "3", "", true),
            ("@Fordham fix", "", "", false),
            ("ask @Ford to fix", "", "", false),
            ("@Marvin hi", "", "", false),
        ];
        for (input, id, rest, ok) in cases {
            let got = at_operator(input, &ops);
            let (gid, grest, gok) = match &got {
                Some((o, r)) => (o.id.as_str(), r.as_str(), true),
                None => ("", "", false),
            };
            assert!(
                gok == ok && gid == id && grest == rest,
                "atOperator({input:?}) = {gid:?}, {grest:?}, {gok}; want {id:?}, {rest:?}, {ok}"
            );
        }
    }

    #[test]
    fn mention_helpers_match_go() {
        assert_eq!(mention_token("hi @for", -1), Some((3, "for".into())));
        assert_eq!(mention_token("hi there", -1), None);
        assert_eq!(insert_mention("hi @for rest", 7, "Ford"), "hi @Ford rest");
        assert_eq!(step_index(0, -1, 3), 2);
        assert_eq!(step_index(2, 1, 3), 0);
        assert_eq!(picker_h(2), 65.0);
        assert_eq!(picker_h(10), 177.0);
    }

    #[test]
    fn run_as_message_formats_with_and_without_source() {
        assert_eq!(run_as_message("Ford", "", "fix tests"), "[run as Ford] fix tests");
        assert_eq!(
            run_as_message("Ford", "sess-1", ""),
            "[run as Ford, hand off from sess-1]"
        );
    }
}
