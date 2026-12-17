//! Port of operators_view.go: Operators settings tab, operator editor form & dialog,
//! delete confirmation, and operator profile/memory/runs page.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use caution::{
    button, checkbox, dialog, glass, grid, hstack, label, panel, progress, px, scroll, select,
    textarea, vstack, Align, GridCol, Node, A,
};
use chrono::Local;
use sb_core::agent::new_id;
use sb_core::effort::efforts;
use sb_core::operator::{
    agency_or_worker, check_operator_fields, AGENCY_ADVISOR, AGENCY_AUTONOMOUS, AGENCY_LEVELS,
    AGENCY_WORKER,
};
use sb_core::providers::{provider_name, PROVIDERS};
use sb_core::time::GoTime;
use sb_core::{Agent, Hub, Operator, Settings};
use sb_opmem::{Entry, Store, CAP, GENERAL, REPO};

use crate::hosts_editors::{input, HERE_TITLE};
use crate::hosts_view::HOST_FORM_W;
use crate::icons::{operator_glyph, operator_ink, OPERATOR_COLORS, OPERATOR_ICONS};
use crate::measure::icon;
use crate::settings_view::{
    hub_models, settings_size, update_settings, SettingsPane, SET_FOOT_H, SET_PAD, SET_CTRL_W,
};
use crate::view::{fill, value_of, View, MOD_LABEL};

pub const RUNS_SHOWN: usize = 50;

pub fn agency_name(agency: &str) -> &'static str {
    match agency {
        AGENCY_ADVISOR => "Advisor",
        AGENCY_AUTONOMOUS => "Autonomous",
        _ => "Worker",
    }
}

pub fn agency_help(agency: &str) -> &'static str {
    match agency {
        AGENCY_ADVISOR => "Proposes a plan and changes nothing until you agree. Runs in Plan mode.",
        AGENCY_AUTONOMOUS => {
            "Works on its own and asks only when blocked or before a step that is hard to undo. Edits without asking."
        }
        _ => "Does the task it was given and asks before going beyond it. Asks before edits and commands.",
    }
}

/// Port of Go `operatorMark(o, size)` (operator_wall.go).
pub fn operator_mark(o: &Operator, size: f64) -> Node {
    icon(operator_glyph(o), size, operator_ink(o))
}

/// Port of Go `plural(n, word)` (stage.go).
pub fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

/// Port of Go `entriesLabel(n)` (operators_view.go).
pub fn entries_label(n: usize) -> String {
    if n == 1 {
        "1 memory entry".to_string()
    } else {
        format!("{n} memory entries")
    }
}

/// Port of Go `kb(n)` (operators_view.go).
pub fn kb(n: usize) -> String {
    if n < 1024 {
        return format!("{n} bytes");
    }
    format!("{:.1} KB", n as f64 / 1024.0).replace(".0 KB", " KB")
}

/// Port of Go `entryWhere(e)` (operator_memory_tool.go).
pub fn entry_where(e: &Entry) -> String {
    if e.scope == REPO {
        e.repo.clone()
    } else {
        GENERAL.to_string()
    }
}

/// Port of Go `operatorsHome()` + `operatorStore(id)` (operator.go).
pub fn operators_home() -> PathBuf {
    let base = sb_platform::data_dir().unwrap_or_else(|_| std::env::temp_dir());
    base.join("switchboard").join("operators")
}

pub fn operator_store(id: &str) -> Store {
    sb_opmem::open(operators_home().join(id))
}

/// Port of Go `Hub.SaveOperator(o)` (operator.go).
pub fn save_operator(hub: &Arc<Hub>, mut o: Operator) -> anyhow::Result<Operator> {
    o.name = o.name.trim().to_string();
    let mut err: Option<anyhow::Error> = None;
    let mut saved = o.clone();
    update_settings(hub, |s| {
        let others: Vec<(&str, &str)> = s
            .operators
            .iter()
            .map(|x| (x.id.as_str(), x.name.as_str()))
            .collect();
        if let Err(e) = check_operator_fields(others, &o.id, &o.name, &o.agency) {
            err = Some(e);
            return;
        }
        if !o.id.is_empty() {
            if let Some(existing) = s.operators.iter_mut().find(|x| x.id == o.id) {
                o.created = existing.created;
                *existing = o.clone();
                saved = o.clone();
                return;
            }
        }
        o.id = new_id();
        o.created = GoTime::now();
        saved = o.clone();
        s.operators.push(o.clone());
    });
    if let Some(e) = err {
        return Err(e);
    }
    Ok(saved)
}

/// Port of Go `Hub.DeleteOperator(id)` (operator.go).
pub fn delete_operator_in_hub(hub: &Arc<Hub>, id: &str) -> anyhow::Result<()> {
    if id.is_empty() {
        anyhow::bail!("no operator to delete");
    }
    for a in hub.agents() {
        let was = {
            let mut inner = a.mu.lock();
            if inner.meta.operator == id {
                inner.meta.operator.clear();
                true
            } else {
                false
            }
        };
        if was {
            hub.each(|v| v.agent_changed(&a));
        }
    }
    let id_s = id.to_string();
    update_settings(hub, |s| {
        s.operators.retain(|o| o.id != id_s);
    });
    operator_store(id).remove_all()
}

/// Port of Go `operatorsShape(set)` (operators_view.go).
pub fn operators_shape(set: &Settings) -> String {
    let mut b = String::new();
    for o in &set.operators {
        b.push_str(&format!(
            "{}{}{}{}{}{};",
            o.id, o.name, o.color, o.icon, o.specialty, o.agency
        ));
    }
    b
}

// ---------------------------------------------------------------- SettingsPane::operators

impl SettingsPane {
    /// Port of Go `(p *settingsPane) operators()` (operators_view.go).
    pub fn operators(&mut self, v: &View) {
        self.section(
            "Profiles",
            &format!(
                "An operator is a standing identity with its own memory. Name one in the command bar, as in @Bob, or let the dispatcher pick one by specialty. To hand a session to one, use Send to operator in its menu, or {MOD_LABEL}K and @Bob while it is open."
            ),
        );
        let ops = self.set.operators.clone();
        for o in ops {
            let store = operator_store(&o.id);
            let entries = store.entries().unwrap_or_default();
            let runs = store.runs().unwrap_or_default();
            let spec = o.specialty.trim();
            let spec_str = if spec.is_empty() { "No specialty" } else { spec };
            let desc = format!(
                "{spec_str} · {} · {} · {}",
                agency_name(agency_or_worker(&o.agency)),
                entries_label(entries.len()),
                plural(runs.len(), "run")
            );
            let title = hstack().gap(10.0).align(Align::Center).kids([
                operator_mark(&o, 14.0),
                label(&o.name).font_size(13.0).color("$ink"),
            ]);
            self.body.add(panel().h(1.0).bg("$edgeSoft"));
            let id_open = o.id.clone();
            let weak_open = v.weak();
            let o_edit = o.clone();
            let weak_edit = v.weak();
            let o_del = o.clone();
            let weak_del = v.weak();
            self.body
                .add(vstack().pad(12.0).gap(4.0).align(Align::Stretch).kids([
                    grid([
                        GridCol::fill(1.0).align(Align::Stretch),
                        GridCol::content().align(Align::End),
                    ])
                    .col_gap(16.0)
                    .kids([
                        title,
                        hstack().gap(6.0).kids([
                            button("Open").on_click(move || {
                                if let Some(vr) = weak_open.upgrade() {
                                    vr.borrow_mut().operator_page(
                                        &id_open,
                                        Rc::new(|v| v.open_settings()),
                                    );
                                }
                            }),
                            button("Edit").on_click(move || {
                                if let Some(vr) = weak_edit.upgrade() {
                                    vr.borrow_mut().edit_operator(
                                        o_edit.clone(),
                                        Rc::new(|v| v.open_settings()),
                                    );
                                }
                            }),
                            button("Delete").on_click(move || {
                                if let Some(vr) = weak_del.upgrade() {
                                    vr.borrow_mut().delete_operator(o_del.clone());
                                }
                            }),
                        ]),
                    ]),
                    label(desc).font_size(12.0).color("$inkFaint").wrap(),
                ]));
        }
        self.row(
            "",
            "Give it a name, a specialty and how much it may do on its own.",
            button("Add operator").primary().on_click(v.cb(|v| {
                v.edit_operator(
                    Operator {
                        agency: AGENCY_WORKER.to_string(),
                        auto_pick: true,
                        ..Default::default()
                    },
                    Rc::new(|v| v.open_settings()),
                );
            })),
        );
    }
}

// ---------------------------------------------------------------- View operator dialogs & page

impl View {
    /// Port of Go `(v *View) editOperator(o, back)` (operators_view.go).
    pub fn edit_operator(&mut self, o: Operator, back: Rc<dyn Fn(&mut View)>) {
        let (form, read) = self.operator_form(o.clone());
        let err_l = label("").font_size(12.0).color("$stFail");
        let err_l_c = err_l.clone();
        let weak_save = self.weak();
        let back_save = back.clone();
        let save = move || {
            let Some(vr) = weak_save.upgrade() else { return };
            let hub = vr.borrow().hub.clone();
            if let Err(err) = save_operator(&hub, read()) {
                err_l_c.set_text(err.to_string());
                return;
            }
            back_save(&mut vr.borrow_mut());
        };
        let title = if o.id.is_empty() {
            "Add operator".to_string()
        } else {
            format!("Edit {}", o.name)
        };
        let weak_cancel = self.weak();
        let back_cancel = back.clone();
        let dlg = dialog(title).card_size(HOST_FORM_W + 60.0, 640.0).kids([
            scroll()
                .anchor(A {
                    left: px(20.0),
                    right: px(20.0),
                    top: px(16.0),
                    bottom: px(64.0),
                    ..A::default()
                })
                .kids([form]),
            err_l.anchor(A {
                left: px(20.0),
                right: px(200.0),
                bottom: px(26.0),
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
                    button("Cancel").on_click(move || {
                        if let Some(vr) = weak_cancel.upgrade() {
                            back_cancel(&mut vr.borrow_mut());
                        }
                    }),
                    button("Save").primary().on_click(save),
                ]),
        ]);
        self.show_dialog(dlg);
    }

    /// Port of Go `(v *View) operatorForm(o)` (operators_view.go).
    pub fn operator_form(&self, mut o: Operator) -> (Node, Rc<dyn Fn() -> Operator>) {
        let set = self.hub.settings();
        const LABEL_W: f64 = 110.0;
        let field_w = HOST_FORM_W - LABEL_W - 12.0;
        let lbl = |s: &str| label(s).font_size(13.0).color("$inkDim");
        let hint = |s: &str| label(s).font_size(12.0).color("$inkFaint").wrap();
        let top_row = |l: &str, n: Node| {
            hstack().gap(12.0).align(Align::Start).span(2).kids([
                panel().w(LABEL_W).h(32.0).kids([lbl(l).anchor(A {
                    left: px(0.0),
                    center_y: px(0.0),
                    ..A::default()
                })]),
                n.fill(1.0),
            ])
        };

        let name = input(&o.name).placeholder("A short name, such as Bob");
        let specialty =
            input(&o.specialty).placeholder("What it is good at, such as Go backends and flaky tests");
        let personality = textarea(&o.personality)
            .rows(2)
            .on_input(|_| {})
            .placeholder("How it works and talks, such as terse and careful");
        let biases = textarea(&o.biases)
            .rows(2)
            .on_input(|_| {})
            .placeholder("What it leans toward, such as small diffs over rewrites");

        if o.color.is_empty() {
            o.color = OPERATOR_COLORS[0].to_string();
        }
        if o.id.is_empty() && o.icon.is_empty() {
            o.icon = OPERATOR_ICONS[0].0.to_string();
        }
        o.agency = agency_or_worker(&o.agency).to_string();

        let mut palette: Vec<String> = OPERATOR_COLORS.iter().map(|s| s.to_string()).collect();
        if !palette.iter().any(|c| c == &o.color) {
            palette.push(o.color.clone());
        }

        let state = Rc::new(RefCell::new(o.clone()));
        let colors = hstack().gap(8.0).align(Align::Center);
        let icons = hstack().gap(4.0).align(Align::Center);

        let paint_icons_ref: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let paint_colors_ref: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));

        let paint_icons: Rc<dyn Fn()> = {
            let icons = icons.clone();
            let state = state.clone();
            let paint_icons_ref = paint_icons_ref.clone();
            Rc::new(move || {
                icons.clear();
                let (cur_icon, cur_color) = {
                    let s = state.borrow();
                    (s.icon.clone(), s.color.clone())
                };
                for &(iname, glyph) in &OPERATOR_ICONS {
                    let on = iname == cur_icon
                        || (cur_icon.is_empty() && iname == OPERATOR_ICONS[0].0);
                    let state_c = state.clone();
                    let pi_ref = paint_icons_ref.clone();
                    icons.add(
                        panel()
                            .w(24.0)
                            .h(24.0)
                            .radius(6.0)
                            .bg("$panelInset")
                            .border(if on { "$accent" } else { "$edgeSoft" }, if on { 2.0 } else { 1.0 })
                            .kids([
                                icon(glyph, 14.0, &cur_color).anchor(A {
                                    center_x: px(0.0),
                                    center_y: px(0.0),
                                    ..A::default()
                                }),
                                glass()
                                    .hover_fill("$hover")
                                    .anchor(fill())
                                    .tip(iname)
                                    .on_pick(move |_, _, _| {
                                        state_c.borrow_mut().icon = iname.to_string();
                                        if let Some(f) = pi_ref.borrow().as_ref() {
                                            f();
                                        }
                                    }),
                            ]),
                    );
                }
            })
        };
        *paint_icons_ref.borrow_mut() = Some(paint_icons.clone());

        let paint_colors: Rc<dyn Fn()> = {
            let colors = colors.clone();
            let state = state.clone();
            let palette = palette.clone();
            let paint_colors_ref = paint_colors_ref.clone();
            let paint_icons = paint_icons.clone();
            Rc::new(move || {
                colors.clear();
                let cur_color = state.borrow().color.clone();
                for tok in &palette {
                    let ring = if *tok == cur_color { "$ink" } else { "$edge" };
                    let state_c = state.clone();
                    let tok_c = tok.clone();
                    let pc_ref = paint_colors_ref.clone();
                    let pi = paint_icons.clone();
                    colors.add(panel().w(26.0).h(26.0).radius(13.0).border(ring, 2.0).kids([
                        panel()
                            .w(18.0)
                            .h(18.0)
                            .radius(9.0)
                            .bg(tok.as_str())
                            .anchor(A {
                                center_x: px(0.0),
                                center_y: px(0.0),
                                ..A::default()
                            }),
                        glass().anchor(fill()).on_pick(move |_, _, _| {
                            state_c.borrow_mut().color = tok_c.clone();
                            if let Some(f) = pc_ref.borrow().as_ref() {
                                f();
                            }
                            pi();
                        }),
                    ]));
                }
            })
        };
        *paint_colors_ref.borrow_mut() = Some(paint_colors.clone());
        paint_colors();
        paint_icons();

        let agency_cols = vec![GridCol::fill(1.0).align(Align::Stretch); AGENCY_LEVELS.len()];
        let agency = grid(agency_cols).col_gap(8.0);
        let paint_agency_ref: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
        let paint_agency: Rc<dyn Fn()> = {
            let agency = agency.clone();
            let state = state.clone();
            let paint_agency_ref = paint_agency_ref.clone();
            Rc::new(move || {
                agency.clear();
                let cur_agency = state.borrow().agency.clone();
                for &lvl in &AGENCY_LEVELS {
                    let on = lvl == cur_agency;
                    let state_c = state.clone();
                    let pa_ref = paint_agency_ref.clone();
                    agency.add(
                        panel()
                            .h(124.0)
                            .radius(6.0)
                            .bg("$panelInset")
                            .border(
                                if on { "$accent" } else { "$edgeSoft" },
                                if on { 2.0 } else { 1.0 },
                            )
                            .kids([
                                vstack()
                                    .gap(4.0)
                                    .align(Align::Stretch)
                                    .anchor(A {
                                        left: px(10.0),
                                        right: px(10.0),
                                        top: px(9.0),
                                        ..A::default()
                                    })
                                    .kids([
                                        label(agency_name(lvl))
                                            .font_size(13.0)
                                            .weight(600)
                                            .color(if on { "$ink" } else { "$inkDim" }),
                                        label(agency_help(lvl))
                                            .font_size(11.0)
                                            .color("$inkFaint")
                                            .wrap(),
                                    ]),
                                glass()
                                    .hover_fill("$hover")
                                    .anchor(fill())
                                    .on_pick(move |_, _, _| {
                                        state_c.borrow_mut().agency = lvl.to_string();
                                        if let Some(f) = pa_ref.borrow().as_ref() {
                                            f();
                                        }
                                    }),
                            ]),
                    );
                }
            })
        };
        *paint_agency_ref.borrow_mut() = Some(paint_agency.clone());
        paint_agency();

        let st_auto = state.clone();
        let auto_pick = checkbox("The dispatcher may pick this operator on its own", o.auto_pick)
            .on_toggle(move |b| st_auto.borrow_mut().auto_pick = b);

        let mut prov_labels = vec!["Default".to_string()];
        for p in PROVIDERS {
            prov_labels.push(provider_name(p).to_string());
        }
        let prov_idx = PROVIDERS
            .iter()
            .position(|&p| p == o.provider)
            .map(|i| i + 1)
            .unwrap_or(0);

        let mut host_names = vec![String::new()];
        let mut host_labels = vec![HERE_TITLE.to_string()];
        for c in &set.hosts {
            host_names.push(c.name.clone());
            host_labels.push(c.name.clone());
        }
        if !o.host.is_empty() && !host_names.iter().any(|h| h == &o.host) {
            host_names.push(o.host.clone());
            host_labels.push(format!("{} (removed)", o.host));
        }

        let half = (field_w - 8.0) / 2.0;
        let model_box = panel().w(half).h(32.0);
        let effort_box = panel().w(half).h(32.0);
        let account_box = panel().w(half).h(32.0);

        let pick = |box_n: &Node, opts: Vec<String>, cur: &str, set_fn: Rc<dyn Fn(String)>| {
            box_n.clear();
            let mut names = vec!["Default".to_string()];
            names.extend(opts);
            if !cur.is_empty() && !names.iter().any(|n| n == cur) {
                names.push(cur.to_string());
            }
            let idx = names.iter().position(|n| n == cur).unwrap_or(0);
            let names_sel = names.clone();
            box_n.add(
                select(names, idx as i32)
                    .on_select(move |i| {
                        let v = if i == 0 {
                            String::new()
                        } else {
                            names_sel.get(i as usize).cloned().unwrap_or_default()
                        };
                        set_fn(v);
                    })
                    .anchor(fill()),
            );
        };

        let fill_effort: Rc<dyn Fn()> = {
            let effort_box = effort_box.clone();
            let state = state.clone();
            Rc::new(move || {
                let (prov, model, cur_eff) = {
                    let s = state.borrow();
                    let p = if s.provider.is_empty() {
                        "claude".to_string()
                    } else {
                        s.provider.clone()
                    };
                    (p, s.model.clone(), s.effort.clone())
                };
                let opts = efforts(&prov, &model).unwrap_or_default();
                let eff = if opts.iter().any(|e| e == &cur_eff) {
                    cur_eff
                } else {
                    state.borrow_mut().effort.clear();
                    String::new()
                };
                let st_e = state.clone();
                pick(
                    &effort_box,
                    opts,
                    &eff,
                    Rc::new(move |e| st_e.borrow_mut().effort = e),
                );
            })
        };

        let fill_model: Rc<dyn Fn()> = {
            let model_box = model_box.clone();
            let state = state.clone();
            let hub = self.hub.clone();
            let fill_effort = fill_effort.clone();
            Rc::new(move || {
                let (prov, cur_model) = {
                    let s = state.borrow();
                    let p = if s.provider.is_empty() {
                        "claude".to_string()
                    } else {
                        s.provider.clone()
                    };
                    (p, s.model.clone())
                };
                let st_m = state.clone();
                let fe = fill_effort.clone();
                pick(
                    &model_box,
                    hub_models(&hub, &prov),
                    &cur_model,
                    Rc::new(move |m| {
                        st_m.borrow_mut().model = m;
                        fe();
                    }),
                );
                fill_effort();
            })
        };

        let fill_account: Rc<dyn Fn()> = {
            let account_box = account_box.clone();
            let state = state.clone();
            let set_c = set.clone();
            Rc::new(move || {
                let (host, cur_acc) = {
                    let s = state.borrow();
                    (s.host.clone(), s.account.clone())
                };
                let names: Vec<String> = set_c
                    .accounts_on(&host)
                    .iter()
                    .map(|a| a.name.clone())
                    .collect();
                let st_a = state.clone();
                pick(
                    &account_box,
                    names,
                    &cur_acc,
                    Rc::new(move |a| st_a.borrow_mut().account = a),
                );
            })
        };

        fill_model();
        fill_account();

        let st_prov = state.clone();
        let fm_prov = fill_model.clone();
        let prov = select(prov_labels, prov_idx as i32).on_select(move |i| {
            let next = if i > 0 {
                PROVIDERS.get((i - 1) as usize).copied().unwrap_or("")
            } else {
                ""
            };
            let changed = {
                let mut s = st_prov.borrow_mut();
                if s.provider != next {
                    s.provider = next.to_string();
                    s.model.clear();
                    s.effort.clear();
                    true
                } else {
                    false
                }
            };
            if changed {
                fm_prov();
            }
        });

        let host_idx = host_names.iter().position(|h| h == &o.host).unwrap_or(0);
        let st_host = state.clone();
        let fa_host = fill_account.clone();
        let host_names_sel = host_names;
        let host_sel = select(host_labels, host_idx as i32).on_select(move |i| {
            let next = host_names_sel.get(i as usize).cloned().unwrap_or_default();
            let changed = {
                let mut s = st_host.borrow_mut();
                if s.host != next {
                    s.host = next;
                    s.account.clear();
                    true
                } else {
                    false
                }
            };
            if changed {
                fa_host();
            }
        });

        let boxed = |n: Node| panel().w(half).h(32.0).kids([n.anchor(fill())]);
        let pair = |a: Node, b: Node| hstack().gap(8.0).kids([a, b]);

        let form = grid([
            GridCol::fixed(LABEL_W),
            GridCol::fill(1.0).align(Align::Stretch),
        ])
        .w(HOST_FORM_W)
        .col_gap(12.0)
        .row_gap(8.0)
        .kids([
            lbl("Name"),
            name.clone(),
            lbl("Color"),
            colors,
            lbl("Icon"),
            icons,
            lbl("Specialty"),
            specialty.clone(),
            top_row("Personality", personality.clone()),
            top_row("Biases", biases.clone()),
            top_row(
                "Agency",
                vstack().gap(4.0).align(Align::Stretch).kids([
                    agency,
                    hint("Bypass permissions still needs your approval in each session."),
                ]),
            ),
            lbl(""),
            vstack().gap(4.0).align(Align::Stretch).kids([
                auto_pick,
                hint("When you name no operator, the dispatcher can choose this one by its specialty and tells you who it chose."),
            ]),
            panel().h(6.0).span(2),
            lbl(""),
            hint("Defaults for its runs. A run can override them. Default uses what a new session would."),
            lbl("Agent"),
            pair(boxed(prov), model_box),
            lbl("Effort"),
            pair(effort_box, panel()),
            lbl("Where"),
            pair(boxed(host_sel), account_box),
        ]);

        let read: Rc<dyn Fn() -> Operator> = Rc::new(move || {
            let mut op = state.borrow().clone();
            op.name = value_of(&name).trim().to_string();
            op.specialty = value_of(&specialty).trim().to_string();
            op.personality = value_of(&personality).trim().to_string();
            op.biases = value_of(&biases).trim().to_string();
            op
        });
        (form, read)
    }

    /// Port of Go `(v *View) deleteOperator(o)` (operators_view.go).
    pub fn delete_operator(&mut self, o: Operator) {
        let store = operator_store(&o.id);
        let entries = store.entries().unwrap_or_default();
        let runs = store.runs().unwrap_or_default();
        let lbl = label(format!(
            "Switchboard deletes {}, its {} and its {}. Sessions running as {} stay on the wall as plain sessions.",
            o.name,
            entries_label(entries.len()),
            plural(runs.len(), "logged run"),
            o.name
        ))
        .font_size(13.0)
        .color("$inkDim")
        .wrap();
        let lbl_c = lbl.clone();
        let id = o.id.clone();
        let weak_v = self.weak();
        let dlg = dialog(format!("Delete {}?", o.name))
            .card_size(440.0, 180.0)
            .kids([
                lbl.anchor(A {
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
                        button("Cancel").on_click(self.cb(View::open_settings)),
                        button("Delete").primary().on_click(move || {
                            if let Some(vr) = weak_v.upgrade() {
                                let hub = vr.borrow().hub.clone();
                                if let Err(err) = delete_operator_in_hub(&hub, &id) {
                                    lbl_c.set_text(err.to_string());
                                    lbl_c.set_color("$stFail");
                                    return;
                                }
                                vr.borrow_mut().open_settings();
                            }
                        }),
                    ]),
            ]);
        self.show_dialog(dlg);
    }

    /// Port of Go `(v *View) openOperator(id)` (operators_view.go).
    pub fn open_operator(&mut self, id: &str) {
        self.operator_page(id, Rc::new(View::close_dialog));
    }

    /// Port of Go `(v *View) operatorPage(id, back)` (operators_view.go).
    pub fn operator_page(&mut self, id: &str, back: Rc<dyn Fn(&mut View)>) {
        let Some(o) = self
            .hub
            .settings()
            .operators
            .into_iter()
            .find(|x| x.id == id)
        else {
            back(self);
            return;
        };
        let pg = Rc::new(RefCell::new(OperatorPage {
            id: id.to_string(),
            filter: String::new(),
            edit: String::new(),
            mem: vstack().gap(0.0).align(Align::Stretch),
        }));
        let (form, read) = self.operator_form(o.clone());
        let note = label("").font_size(12.0).color("$inkDim");
        let note_c = note.clone();
        let hub = self.hub.clone();
        let save = move || match save_operator(&hub, read()) {
            Err(err) => {
                note_c.set_text(err.to_string());
                note_c.set_color("$stFail");
            }
            Ok(saved) => {
                note_c.set_text(format!("Saved {}. New runs use it.", saved.name));
                note_c.set_color("$inkDim");
            }
        };
        let mem_node = pg.borrow().mem.clone();
        let body = vstack().gap(0.0).align(Align::Stretch).anchor(A {
            left: px(SET_PAD),
            right: px(SET_PAD),
            top: px(18.0),
            ..A::default()
        });
        body.kids([
            hstack().gap(10.0).align(Align::Center).kids([
                operator_mark(&o, 20.0),
                label(&o.name).font_size(18.0).weight(650),
            ]),
            panel().h(8.0),
            label("Profile").font_size(13.0).weight(600).color("$ink"),
            panel().h(10.0),
            form,
            mem_node,
        ]);
        draw_operator_memory(&pg, self);
        body.add(panel().h(24.0));
        let (bw, bh) = self.body_size();
        let (w, h) = settings_size(bw, bh);
        let weak_done = self.weak();
        let back_done = back.clone();
        let dlg = dialog("Operator").card_size(w, h).kids([
            scroll()
                .anchor(A {
                    left: px(0.0),
                    right: px(0.0),
                    top: px(0.0),
                    bottom: px(SET_FOOT_H),
                    ..A::default()
                })
                .kids([body]),
            panel().h(1.0).bg("$edgeSoft").anchor(A {
                left: px(0.0),
                right: px(0.0),
                bottom: px(SET_FOOT_H),
                ..A::default()
            }),
            note.anchor(A {
                left: px(20.0),
                right: px(200.0),
                bottom: px(22.0),
                ..A::default()
            }),
            hstack()
                .gap(8.0)
                .anchor(A {
                    right: px(20.0),
                    bottom: px(14.0),
                    ..A::default()
                })
                .kids([
                    button("Done").on_click(move || {
                        if let Some(vr) = weak_done.upgrade() {
                            back_done(&mut vr.borrow_mut());
                        }
                    }),
                    button("Save").primary().on_click(save),
                ]),
        ]);
        self.show_dialog(dlg);
    }
}

/// Port of Go `operatorPage` (operators_view.go).
pub struct OperatorPage {
    pub id: String,
    pub filter: String,
    pub edit: String,
    pub mem: Node,
}

fn op_section(mem: &Node, title: &str, note: &str) {
    mem.add(panel().h(26.0));
    mem.add(label(title).font_size(13.0).weight(600).color("$ink"));
    if !note.is_empty() {
        mem.add(panel().h(4.0));
        mem.add(label(note).font_size(12.0).color("$inkFaint").wrap());
    }
    mem.add(panel().h(8.0));
}

fn draw_operator_memory(pg: &Rc<RefCell<OperatorPage>>, v: &View) {
    let (id, mem) = {
        let p = pg.borrow();
        (p.id.clone(), p.mem.clone())
    };
    let o_name = v
        .hub
        .settings()
        .operators
        .into_iter()
        .find(|x| x.id == id)
        .map(|o| o.name)
        .unwrap_or_default();
    let store = operator_store(&id);
    let (all, err) = match store.entries() {
        Ok(list) => (list, None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };
    mem.clear();

    let mut used = 0usize;
    let mut repos: Vec<String> = Vec::new();
    for e in &all {
        used += e.size();
        if e.scope == REPO && !repos.contains(&e.repo) {
            repos.push(e.repo.clone());
        }
    }
    repos.sort();
    op_section(
        &mem,
        "Memory",
        &format!(
            "{o_name} writes entries while it works and when a session ends. A run loads the general entries and those for its repo."
        ),
    );
    if let Some(e) = err {
        mem.add(label(e).font_size(12.0).color("$stFail").wrap());
    }

    let mut size_note = format!("{} of {}", kb(used), kb(CAP));
    let mut size_ink = "$inkDim";
    if used > CAP {
        size_note.push_str(". Over the cap: the next reflection merges and drops entries.");
        size_ink = "$stNeed";
    }
    let mut filters = vec!["All entries".to_string(), "General".to_string()];
    let mut keys = vec![String::new(), GENERAL.to_string()];
    for r in &repos {
        filters.push(r.clone());
        keys.push(r.clone());
    }
    let cur_filter = {
        let mut p = pg.borrow_mut();
        if !keys.contains(&p.filter) {
            p.filter.clear();
        }
        p.filter.clone()
    };
    let f_idx = keys.iter().position(|k| k == &cur_filter).unwrap_or(0);
    let pg_sel = pg.clone();
    let weak_sel = v.weak();
    let keys_sel = keys;
    let filter_node = select(filters, f_idx as i32)
        .on_select(move |i| {
            if let Some(k) = keys_sel.get(i as usize) {
                {
                    let mut p = pg_sel.borrow_mut();
                    p.filter = k.clone();
                    p.edit.clear();
                }
                if let Some(vr) = weak_sel.upgrade() {
                    draw_operator_memory(&pg_sel, &vr.borrow());
                }
            }
        })
        .w(SET_CTRL_W);

    mem.add(
        grid([
            GridCol::fill(1.0).align(Align::Stretch),
            GridCol::content().align(Align::End),
        ])
        .col_gap(16.0)
        .kids([
            hstack().gap(10.0).align(Align::Center).kids([
                progress((used as f64 / CAP as f64).min(1.0)).w(140.0),
                label(size_note)
                    .font_size(12.0)
                    .color(size_ink)
                    .wrap()
                    .fill(1.0),
            ]),
            filter_node,
        ]),
    );
    mem.add(panel().h(10.0));

    let cur_edit = pg.borrow().edit.clone();
    let mut shown = 0usize;
    for e in all.iter().rev() {
        let keep = match cur_filter.as_str() {
            "" => true,
            GENERAL => e.scope == GENERAL,
            repo => e.repo == repo,
        };
        if !keep {
            continue;
        }
        shown += 1;
        mem.add(panel().h(1.0).bg("$edgeSoft"));
        if e.id == cur_edit {
            mem.add(entry_editor(pg, v, store.clone(), e.clone()));
        } else {
            mem.add(entry_row(pg, v, store.clone(), e));
        }
    }
    if shown == 0 {
        let msg = if all.is_empty() {
            "No memory yet."
        } else {
            "No entries match."
        };
        mem.add(label(msg).font_size(12.0).color("$inkFaint"));
    }

    draw_operator_runs(&mem, v, &store);
}

fn entry_row(pg: &Rc<RefCell<OperatorPage>>, v: &View, store: Store, e: &Entry) -> Node {
    let mut meta = format!(
        "{} · updated {} · {}",
        entry_where(e),
        e.updated.with_timezone(&Local).format("%b %-d %Y"),
        kb(e.size())
    );
    if e.recalls > 0 {
        meta.push_str(&format!(" · {}", plural(e.recalls as usize, "recall")));
    }
    let id_edit = e.id.clone();
    let pg_edit = pg.clone();
    let weak_edit = v.weak();
    let id_del = e.id.clone();
    let pg_del = pg.clone();
    let weak_del = v.weak();
    vstack().pad(12.0).gap(6.0).align(Align::Stretch).kids([
        grid([
            GridCol::fill(1.0).align(Align::Stretch),
            GridCol::content().align(Align::End),
        ])
        .col_gap(16.0)
        .kids([
            label(meta).font_size(11.0).color("$inkFaint"),
            hstack().gap(6.0).kids([
                button("Edit").on_click(move || {
                    pg_edit.borrow_mut().edit = id_edit.clone();
                    if let Some(vr) = weak_edit.upgrade() {
                        draw_operator_memory(&pg_edit, &vr.borrow());
                    }
                }),
                button("Delete").on_click(move || {
                    if let Err(err) = store.delete(&id_del) {
                        pg_del
                            .borrow()
                            .mem
                            .add(label(err.to_string()).font_size(12.0).color("$stFail"));
                        return;
                    }
                    if let Some(vr) = weak_del.upgrade() {
                        draw_operator_memory(&pg_del, &vr.borrow());
                    }
                }),
            ]),
        ]),
        label(&e.body)
            .font_size(13.0)
            .color("$ink")
            .wrap()
            .selectable(),
    ])
}

fn entry_editor(pg: &Rc<RefCell<OperatorPage>>, v: &View, store: Store, e: Entry) -> Node {
    let text = textarea(&e.body).rows(4).on_input(|_| {});
    let repo = input(&e.repo).placeholder("Repo, such as github.com/you/app");
    let scopes = ["General", "One repo"];
    let scope = Rc::new(RefCell::new(if e.scope == REPO { 1i32 } else { 0i32 }));
    let scope_sel = {
        let init_scope = *scope.borrow();
        let scope = scope.clone();
        select(scopes, init_scope)
            .on_select(move |i| *scope.borrow_mut() = i)
            .w(140.0)
    };
    let err_l = label("").font_size(12.0).color("$stFail");
    let save = {
        let text = text.clone();
        let repo = repo.clone();
        let scope = scope.clone();
        let err_l = err_l.clone();
        let pg = pg.clone();
        let weak_v = v.weak();
        let e = e.clone();
        move || {
            let mut next = e.clone();
            next.body = value_of(&text);
            if *scope.borrow() == 1 {
                next.scope = REPO.to_string();
                next.repo = value_of(&repo).trim().to_string();
            } else {
                next.scope = GENERAL.to_string();
                next.repo.clear();
            }
            if let Err(err) = store.put(next) {
                err_l.set_text(err.to_string());
                return;
            }
            pg.borrow_mut().edit.clear();
            if let Some(vr) = weak_v.upgrade() {
                draw_operator_memory(&pg, &vr.borrow());
            }
        }
    };
    let pg_cancel = pg.clone();
    let weak_cancel = v.weak();
    vstack().pad(12.0).gap(8.0).align(Align::Stretch).kids([
        text,
        hstack().gap(8.0).align(Align::Center).kids([
            scope_sel,
            repo.fill(1.0),
            button("Cancel").on_click(move || {
                pg_cancel.borrow_mut().edit.clear();
                if let Some(vr) = weak_cancel.upgrade() {
                    draw_operator_memory(&pg_cancel, &vr.borrow());
                }
            }),
            button("Save").primary().on_click(save),
        ]),
        err_l,
    ])
}

fn draw_operator_runs(mem: &Node, v: &View, store: &Store) {
    let (runs, err) = match store.runs() {
        Ok(r) => (r, None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };
    let note = if runs.len() > RUNS_SHOWN {
        format!(
            "The last {RUNS_SHOWN} of {} runs, newest first. Open goes to sessions still on the wall.",
            runs.len()
        )
    } else {
        "One line per run, newest first. Open goes to sessions still on the wall.".to_string()
    };
    op_section(mem, "Runs", &note);
    if let Some(e) = err {
        mem.add(label(e).font_size(12.0).color("$stFail").wrap());
    }
    if runs.is_empty() {
        mem.add(label("No runs yet.").font_size(12.0).color("$inkFaint"));
        return;
    }
    let mut live: HashMap<String, Arc<Agent>> = HashMap::new();
    for a in v.hub.agents() {
        live.insert(a.snapshot().meta.id, a);
    }
    let start = runs.len().saturating_sub(RUNS_SHOWN);
    for r in runs[start..].iter().rev() {
        let open = if let Some(a) = live.get(&r.session).cloned() {
            let weak_v = v.weak();
            button("Open").on_click(move || {
                if let Some(vr) = weak_v.upgrade() {
                    let mut v = vr.borrow_mut();
                    v.close_dialog();
                    if let Some(h) = v.hooks.focus.clone() {
                        h.open_focus(&mut v, &a);
                    }
                }
            })
        } else {
            panel().w(1.0).h(26.0)
        };
        mem.add(panel().h(1.0).bg("$edgeSoft"));
        mem.add(vstack().pad(10.0).gap(0.0).align(Align::Stretch).kids([
            grid([
                GridCol::fill(1.0).align(Align::Stretch),
                GridCol::content().align(Align::End),
            ])
            .col_gap(16.0)
            .kids([label(r.line()).font_size(12.0).color("$inkDim").wrap(), open]),
        ]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use crate::settings_view::{node_texts, DefaultSettingsHooks, SettingsView};

    #[test]
    fn formatting_helpers_match_go() {
        assert_eq!(entries_label(0), "0 memory entries");
        assert_eq!(entries_label(1), "1 memory entry");
        assert_eq!(entries_label(3), "3 memory entries");
        assert_eq!(plural(1, "run"), "1 run");
        assert_eq!(plural(2, "run"), "2 runs");
        assert_eq!(kb(512), "512 bytes");
        assert_eq!(kb(2048), "2 KB");
        assert_eq!(kb(1536), "1.5 KB");
        assert_eq!(
            entry_where(&Entry {
                scope: REPO.into(),
                repo: "github.com/a/b".into(),
                ..Default::default()
            }),
            "github.com/a/b"
        );
        assert_eq!(
            entry_where(&Entry {
                scope: GENERAL.into(),
                ..Default::default()
            }),
            "general"
        );
    }

    #[test]
    fn save_delete_and_render_operators_tab_and_page() {
        let hub = Hub::new(BTreeMap::new(), "");
        let op = save_operator(
            &hub,
            Operator {
                name: "Bob".into(),
                specialty: "Rust UI".into(),
                agency: AGENCY_AUTONOMOUS.into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!op.id.is_empty());
        assert!(save_operator(
            &hub,
            Operator {
                name: "bob".into(),
                ..Default::default()
            }
        )
        .is_err());

        update_settings(&hub, |s| s.settings_tab = "Operators".into());
        let vr = View::new(None, hub.clone(), false);
        vr.borrow_mut()
            .install_settings_hooks(Rc::new(DefaultSettingsHooks));
        vr.borrow_mut().body = Some(panel());
        vr.borrow_mut().open_settings();

        let sv = vr.borrow().settings.get::<SettingsView>().unwrap();
        let texts = node_texts(&sv.borrow().pane_box).join("\n");
        assert!(texts.contains("Bob"), "Operators tab missing Bob:\n{texts}");
        assert!(texts.contains("Rust UI · Autonomous"));
        assert!(texts.contains("Add operator"));

        // Operator page renders Profile, Memory, and Runs sections.
        vr.borrow_mut().open_operator(&op.id);
        let dlg = vr.borrow().dialog.clone().expect("operator page dialog");
        let page_texts = node_texts(&dlg).join("\n");
        for want in ["Operator", "Profile", "Memory", "No memory yet.", "Runs", "No runs yet."] {
            assert!(page_texts.contains(want), "Operator page lacks {want:?}");
        }

        // Edit form reads back fields cleanly.
        let (_form, read) = vr.borrow().operator_form(op.clone());
        let read_back = read();
        assert_eq!(read_back.name, "Bob");
        assert_eq!(read_back.specialty, "Rust UI");
        assert_eq!(read_back.agency, AGENCY_AUTONOMOUS);

        // Delete removes operator from settings.
        delete_operator_in_hub(&hub, &op.id).unwrap();
        assert!(hub.settings().operators.is_empty());
    }
}
