//! Port of settings_view.go, link.go (settings cards), and usage.go (UI gauges, chip, dialog).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use caution::{
    button, checkbox, dialog, glass, grid, hstack, image, label, panel, px, scroll,
    select, vstack, Align, GridCol, Node, A,
};
use chrono::{DateTime, Utc};
use sb_core::caps::{session_cap, GOAL_CAP_CHOICES, POLICY_FILE, SESSION_CAP_CHOICES};
use sb_core::effort::efforts;
use sb_core::gallery::{
    gallery_loaded_at, gallery_now, gallery_stale, load_gallery, sprite_installed, theme_installed,
    Gallery, GalleryTheme,
};
use sb_core::hub::fix_dispatcher_place;
use sb_core::providers::{provider_name, provider_or_claude, PROVIDERS};
use sb_core::sprite::{
    export_sprite, parse_sprite_file, set_sprite_on, sprite_frame, sprite_named, sprite_names,
    sprites_on, without_name, SPRITE_H, SPRITE_W,
};
use sb_core::style::{
    export_theme, parse_theme_file, theme_names, ThemeDef, ThemeSet, Tokens,
};
use sb_core::time::GoTime;
use sb_core::ui_data::ui_resets;
use sb_core::usage::{
    limit_bar, limit_color, limit_columns, limit_keys, limit_name, limit_pct, limits_width,
    LimitSize, LIMIT_BAR_W, LIMIT_GROUP_GAP, LIMIT_LABEL_GAP, LIMIT_ROW_GAP,
};
use sb_core::{Hub, InstallLink, Limits, Settings, SpriteDef};
use sb_repo::policy::worktree_rule;

use crate::header::{worst_limit, CONTROL_PAD_X};
use crate::hosts_view::{hosts_shape, HostTest};
use crate::icons::{
    IC_BRAIN, IC_CHECK, IC_CLAPPER, IC_HEADSET, IC_PALETTE, IC_SERVER, IC_SLIDERS, IC_SPARKLES,
};
use crate::look::theme_tokens_for;
use crate::measure::{icon, text_w};
use crate::operators_view::operators_shape;
use crate::script_view::scripts_shape;
use crate::view::{
    fill, hub_limits, index_of, set_kid, set_kids, ChipKey, LimitGauge, LimitGroup, SettingsHooks,
    View, MODES, MODE_LABELS, MOD_LABEL,
};

/// Whether the app is running in a native desktop window (Go `windowed`).
pub static WINDOWED: AtomicBool = AtomicBool::new(false);

/// Whether Switchboard is running in demo mode (Go `demoRun`).
pub static DEMO_RUN: AtomicBool = AtomicBool::new(false);

/// Current app version string (Go `version`).
pub const VERSION: &str = "dev";

pub const HAS_NOTIFICATIONS: bool = cfg!(target_os = "macos");
pub const HAS_FILE_DIALOG: bool = cfg!(any(target_os = "macos", target_os = "windows"));
pub const SHIFT_AT_START: bool = cfg!(any(target_os = "macos", target_os = "windows"));

pub const SET_MIN_W: f64 = 520.0;
pub const SET_MAX_W: f64 = 880.0;
pub const SET_MIN_H: f64 = 420.0;
pub const SET_MAX_H: f64 = 640.0;
pub const SET_MARGIN: f64 = 40.0;
pub const SET_EDGE: f64 = 8.0;
pub const SET_SIDE_W: f64 = 184.0;
pub const SET_SIDE_SLIM: f64 = 56.0;
pub const SET_SLIM_BELOW: f64 = 640.0;
pub const SET_FOOT_H: f64 = 56.0;
pub const SET_PAD: f64 = 28.0;
pub const SET_CTRL_W: f64 = 220.0;
pub const THEME_CARD_H: f64 = 76.0;
pub const THEME_CARD_MIN: f64 = 150.0;
pub const SPRITE_CARD_H: f64 = 92.0;
pub const SPRITE_CARD_MIN: f64 = 176.0;
pub const CARD_GAP: f64 = 12.0;
pub const GALLERY_TEXT_H: f64 = 36.0;
pub const BUSY_FRAME: Duration = Duration::from_millis(125);

pub const WORKTREE_RULES: [&str; 3] = ["whenBusy", "always", "never"];
pub const WORKTREE_RULE_LABELS: [&str; 3] = [
    "When another session is in the repo",
    "Always",
    "Never",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotifyEvent {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
}

pub const NOTIFY_EVENTS: [NotifyEvent; 4] = [
    NotifyEvent {
        key: "need",
        label: "A session needs you",
        help: "It asks a question or wants permission.",
    },
    NotifyEvent {
        key: "done",
        label: "A session finishes its turn",
        help: "",
    },
    NotifyEvent {
        key: "fail",
        label: "A session fails",
        help: "",
    },
    NotifyEvent {
        key: "goal",
        label: "A goal finishes",
        help: "",
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsTab {
    pub name: &'static str,
    pub icon: &'static str,
}

pub const SETTINGS_TABS: [SettingsTab; 7] = [
    SettingsTab { name: "General", icon: IC_SLIDERS },
    SettingsTab { name: "Appearance", icon: IC_PALETTE },
    SettingsTab { name: "Animations", icon: IC_CLAPPER },
    SettingsTab { name: "Agents", icon: IC_BRAIN },
    SettingsTab { name: "Hosts", icon: IC_SERVER },
    SettingsTab { name: "Operators", icon: IC_HEADSET },
    SettingsTab { name: "Scripts", icon: IC_SPARKLES },
];

pub fn settings_tab_index(name: &str) -> usize {
    SETTINGS_TABS
        .iter()
        .position(|t| t.name == name)
        .unwrap_or(0)
}

/// Port of Go `settingsSize(vw, vh)` (settings_view.go).
pub fn settings_size(vw: f64, vh: f64) -> (f64, f64) {
    let fit = |view: f64, lo: f64, hi: f64| {
        hi.min(view - 2.0 * SET_MARGIN)
            .max(lo.min(view - 2.0 * SET_EDGE))
    };
    (fit(vw, SET_MIN_W, SET_MAX_W), fit(vh, SET_MIN_H, SET_MAX_H))
}

/// Port of Go `Hub.UpdateSettings` (hub.go).
pub fn update_settings(hub: &Arc<Hub>, f: impl FnOnce(&mut Settings)) {
    update_settings_inner(hub, f, false);
}

/// Port of Go `Hub.UseUI` (hub.go).
pub fn use_ui_settings(hub: &Arc<Hub>, f: impl FnOnce(&mut Settings)) {
    update_settings_inner(hub, f, true);
}

fn update_settings_inner(hub: &Arc<Hub>, f: impl FnOnce(&mut Settings), end_skip: bool) {
    let has_host_confs = {
        let mut inner = hub.mu.lock();
        f(&mut inner.settings);
        fix_dispatcher_place(&mut inner.settings);
        if end_skip {
            inner.ui_skip = false;
        }
        inner.host_confs.is_some()
    };
    hub.save();
    if has_host_confs {
        let hosts = hub.hosts();
        std::thread::spawn(move || hosts.apply_hosts());
    }
    hub.each(|v| v.settings_changed());
}

/// Port of Go `Hub.SetDispatcherModel` (hub.go).
pub fn set_dispatcher_model(hub: &Arc<Hub>, model: &str) {
    {
        let mut d = hub.dispatcher.mu.lock();
        d.meta.model = model.to_string();
    }
    hub.save();
    let d = hub.dispatcher.clone();
    hub.each(|v| v.agent_changed(&d));
}

/// Port of Go `Hub.models(provider)` (models.go).
pub fn hub_models(hub: &Arc<Hub>, provider: &str) -> Vec<String> {
    hub.models(provider)
}

/// Port of Go `Hub.dispatcherModelChoices()` (hub.go).
pub fn dispatcher_model_choices(hub: &Arc<Hub>) -> (Vec<String>, usize) {
    let snap = hub.dispatcher.snapshot();
    let model = snap.meta.model;
    let prov = provider_or_claude(&snap.meta.provider);
    let mut names = vec!["Default".to_string()];
    names.extend(hub_models(hub, prov));
    if !model.is_empty() && !names.iter().any(|n| n == &model) {
        names.push(model.clone());
    }
    let cur = names.iter().position(|n| n == &model).unwrap_or(0);
    (names, cur)
}

/// Port of Go `uiNamesIn(set)` (ui_slots.go).
pub fn ui_names_in(set: &Settings) -> Vec<String> {
    let mut names: Vec<String> = set.interfaces.keys().cloned().collect();
    names.sort();
    names
}

/// Port of Go `shareFileName(title)` (theme_tools.go).
pub fn share_file_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|r| {
            if r"/\:*?<>|".contains(r) || r == '"' || (r as u32) < (' ' as u32) {
                '-'
            } else {
                r
            }
        })
        .collect();
    format!("{name}.json")
}

/// Port of Go `saveTheme(h, t)` (theme_tools.go).
pub fn save_theme(hub: &Arc<Hub>, t: ThemeDef) {
    update_settings(hub, |s| {
        s.themes.insert(t.name.clone(), t.tokens);
        if t.look.background.is_none() && t.look.effects.is_none() {
            s.theme_looks.remove(&t.name);
        } else {
            s.theme_looks.insert(t.name.clone(), t.look);
        }
        s.theme = t.name;
    });
}

/// Port of Go `saveSprite(h, title, def)` (sprite_tools.go).
pub fn save_sprite(hub: &Arc<Hub>, title: &str, def: SpriteDef) {
    update_settings(hub, |s| {
        s.sprites.insert(title.to_string(), def);
        s.sprites_off = without_name(&s.sprites_off, title);
    });
}

/// Port of Go `reduceMotion()`.
pub fn reduce_motion() -> bool {
    sb_platform::reduce_motion()
}

/// Port of Go `interfaceHelp()` (settings_view.go).
pub fn interface_help() -> String {
    let mut help = "The layout every window shows. Ask the dispatcher to draw a new one.".to_string();
    if SHIFT_AT_START {
        help.push_str(" Hold Shift while Switchboard starts to return to Default.");
    }
    help
}

/// Port of Go `syncChecked(cb, on)` (settings_view.go).
pub fn sync_checked(cb: &Node, on: bool) {
    if cb.prop_bool("checked").unwrap_or(false) != on {
        cb.set_checked(on);
    }
}

/// Port of Go `syncSelected(sel, i)` (settings_view.go).
pub fn sync_selected(sel: &Node, i: usize) {
    if sel.prop_i64("selected").unwrap_or(-1) != i as i64 {
        sel.set_prop("selected", i as i64);
    }
}

/// Port of Go `rowText(title, desc)` (settings_view.go).
pub fn row_text(title: &str, desc: &str) -> Node {
    let text = vstack().gap(3.0).align(Align::Stretch);
    if !title.is_empty() {
        text.add(label(title).font_size(13.0).color("$ink").wrap());
    }
    if !desc.is_empty() {
        text.add(label(desc).font_size(12.0).color("$inkFaint").wrap());
    }
    text
}

/// Port of Go `appearanceShape(set)` (settings_view.go).
pub fn appearance_shape(set: &Settings) -> String {
    let tnames = theme_names(set.themes.keys());
    let unames = ui_names_in(set);
    let sig = theme_tokens_sig(set);
    format!("{}|{}|{:?}", tnames.join(","), unames.join(","), sig)
}

/// Port of Go `themeTokensSig(set)` (settings_view.go).
pub fn theme_tokens_sig(set: &Settings) -> Vec<String> {
    let mut sig = Vec::new();
    for n in theme_names(set.themes.keys()) {
        let t = theme_tokens_for(set, &n);
        let get = |k: &str| t.get(k).map(String::as_str).unwrap_or("");
        sig.push(format!(
            "{}{}{}{}",
            get("bg"),
            get("panel"),
            get("accent"),
            get("ink")
        ));
    }
    sig
}

/// Port of Go `paneShape(v, tab, set)` (settings_view.go).
pub fn pane_shape(v: &View, tab: &str, set: &Settings) -> String {
    match tab {
        "Appearance" => appearance_shape(set),
        "Animations" => sprite_names(&set.sprites).join(","),
        "Agents" => agents_shape(v, set),
        "Hosts" => hosts_shape(&v.hub, set),
        "Operators" => operators_shape(set),
        "Scripts" => scripts_shape(v, set),
        _ => String::new(),
    }
}

/// Port of Go `agentsShape(v, set)` (settings_view.go).
pub fn agents_shape(v: &View, set: &Settings) -> String {
    let (models, cur) = dispatcher_model_choices(&v.hub);
    format!(
        "{}|{:?}|{:?}|{:?}|{}",
        set.provider,
        hub_models(&v.hub, &set.provider),
        efforts(&set.provider, &set.model),
        models,
        cur
    )
}

/// Port of Go `settingsView` (settings_view.go).
pub struct SettingsView {
    pub dialog: Node,
    pub tab: usize,
    pub w: f64,
    pub h: f64,
    pub slim: bool,
    pub cols: usize,
    pub pane: Option<SettingsPaneState>,
    pub rows: Vec<Node>,
    pub pane_box: Node,
    pub scroll: Option<Node>,
    pub side: Node,
    pub shape: String,
    pub anim_gen: u64,
    pub anim_frames: Vec<Rc<dyn Fn(usize)>>,
    pub note: String,
    pub note_err: bool,
    pub note_tab: String,
    pub sprite_out: String,
    pub preview: String,
    pub link: Option<InstallLink>,
    pub link_previewed: bool,
    pub tests: HashMap<String, Rc<RefCell<HostTest>>>,
}

/// Stored state of the active settings pane (for live `refresh` and preview border updates).
pub struct SettingsPaneState {
    pub set: Settings,
    pub body: Node,
    pub syncs: Vec<Rc<dyn Fn(&Settings)>>,
    pub previews: Vec<Rc<dyn Fn()>>,
}

/// Builder passed to each tab's renderer (`general`, `appearance`, `animations`, `agents`,
/// `hosts`, `operators`, `scripts`).
pub struct SettingsPane {
    pub sv: Rc<RefCell<SettingsView>>,
    pub set: Settings,
    pub body: Node,
    pub syncs: Vec<Rc<dyn Fn(&Settings)>>,
    pub previews: Vec<Rc<dyn Fn()>>,
    pub w: f64,
    pub side_w: f64,
    pub cols: usize,
    pub tab_name: &'static str,
}

impl SettingsView {
    pub fn side_w(&self) -> f64 {
        if self.slim {
            SET_SIDE_SLIM
        } else {
            SET_SIDE_W
        }
    }

    pub fn columns(&self) -> usize {
        let card = if SETTINGS_TABS[self.tab].name == "Animations" {
            SPRITE_CARD_MIN
        } else {
            THEME_CARD_MIN
        };
        let inner = self.w - self.side_w() - 2.0 * SET_PAD;
        (((inner + CARD_GAP) / (card + CARD_GAP)) as isize).max(1) as usize
    }

    pub fn mark_preview(&self) {
        if let Some(p) = &self.pane {
            for mark in &p.previews {
                mark();
            }
        }
    }
}

impl SettingsPane {
    pub fn ctrl_w(&self) -> f64 {
        SET_CTRL_W.min((self.w - self.side_w - 2.0 * SET_PAD) / 2.0)
    }

    /// Port of Go `(p *settingsPane) section(title, note)`.
    pub fn section(&mut self, title: &str, note: &str) {
        self.body.add(panel().h(22.0));
        self.body.add(label(title).font_size(13.0).weight(600).color("$ink"));
        if !note.is_empty() {
            self.body.add(panel().h(4.0));
            self.body
                .add(label(note).font_size(12.0).color("$inkFaint").wrap());
        }
        self.body.add(panel().h(8.0));
    }

    /// Port of Go `(p *settingsPane) row(title, desc, control)`.
    pub fn row(&mut self, title: &str, desc: &str, control: Node) {
        self.row_with(row_text(title, desc), control);
    }

    /// Port of Go `(p *settingsPane) rowWith(text, control)`.
    pub fn row_with(&mut self, text: Node, control: Node) {
        let mut col = GridCol::content().align(Align::End);
        if control.node_type() == caution::wire::Type::Select {
            col.px = self.ctrl_w();
            control.w(col.px);
        }
        self.body.add(panel().h(1.0).bg("$edgeSoft"));
        self.body
            .add(vstack().pad(12.0).gap(0.0).align(Align::Stretch).kids([
                grid([GridCol::fill(1.0).align(Align::Stretch), col])
                    .col_gap(16.0)
                    .kids([text, control]),
            ]));
    }

    /// Port of Go `(p *settingsPane) toggle(title, desc, on, flip)`.
    pub fn toggle(
        &mut self,
        v: &View,
        title: &str,
        desc: &str,
        on: impl Fn(&Settings) -> bool + 'static,
        flip: impl Fn(&mut Settings, bool) + 'static,
    ) {
        let cb = checkbox("", on(&self.set));
        let hub = v.hub.clone();
        cb.on_toggle(move |b| {
            update_settings(&hub, |s| flip(s, b));
        });
        let cb_sync = cb.clone();
        self.syncs.push(Rc::new(move |set| {
            sync_checked(&cb_sync, on(set));
        }));
        self.row(title, desc, cb);
    }

    fn build(&mut self, v: &mut View, tab: &str) {
        match tab {
            "General" => self.general(v),
            "Appearance" => self.appearance(v),
            "Animations" => self.animations(v),
            "Agents" => self.agents(v),
            "Hosts" => self.hosts(v),
            "Operators" => self.operators(v),
            "Scripts" => self.scripts(v),
            _ => {}
        }
    }

    fn general(&mut self, v: &mut View) {
        self.section("Tour", "");
        self.row(
            "Show the tour",
            "Bean shows you around again.",
            button("Show the tour").on_click(v.cb(|v| {
                v.close_dialog();
                v.start_tour_if_available();
            })),
        );
        self.section("What's new", "");
        self.row(
            "Release notes",
            "What changed in each version of Switchboard.",
            button("What's new").on_click(v.cb(|v| {
                v.close_dialog();
                if let Some(h) = v.hooks.settings.clone() {
                    h.check_news(v);
                }
            })),
        );
        self.section("Sound", "");
        self.toggle(
            v,
            "Play a sound when a session needs you",
            "Plays a soft tone when a session asks a question or waits for approval.",
            |s| s.sounds,
            |s, b| s.sounds = b,
        );
        if cfg!(target_os = "macos") {
            self.section("Menu bar", "");
            self.toggle(
                v,
                "Show sessions that need you in the menu bar",
                "Lists each waiting session with its question or request. Allow, deny or pick an answer from the menu.",
                |s| s.menu_bar,
                |s, b| s.menu_bar = b,
            );
        }
        if HAS_NOTIFICATIONS {
            self.section("Notify me when", "Shown while Switchboard is in the background.");
            for e in NOTIFY_EVENTS {
                let key = e.key;
                self.toggle(
                    v,
                    e.label,
                    e.help,
                    move |s| !s.notify_off.iter().any(|k| k == key),
                    move |s, b| {
                        s.notify_off.retain(|k| k != key);
                        if !b {
                            s.notify_off.push(key.to_string());
                        }
                    },
                );
            }
        }
        self.section("Clean up", "");
        let clean_names = ["Archive", "Remove"];
        let clean_index = |set: &Settings| if set.clean_archives() { 0usize } else { 1usize };
        let hub = v.hub.clone();
        let clean = select(clean_names, clean_index(&self.set) as i32).on_select(move |i| {
            update_settings(&hub, |s| {
                s.clean_up = if i == 1 {
                    "remove".to_string()
                } else {
                    String::new()
                };
            });
        });
        let clean_sync = clean.clone();
        self.syncs.push(Rc::new(move |set| {
            sync_selected(&clean_sync, clean_index(set));
        }));
        self.row(
            "Finished sessions",
            "What the broom button does with finished sessions and goals. Archive takes them off the wall and keeps them, with their worktrees, under Archived sessions. Remove deletes them, and skips any whose worktree holds unsaved work.",
            clean,
        );
        self.section("Branches", "");
        self.toggle(
            v,
            "Pull requests and merges",
            "Adds a pull request, checks and merge button to a worktree session's header and menu. Uses gh or glab when installed, and a local squash merge for other remotes.",
            |s| s.finish,
            |s, b| s.finish = b,
        );
        self.section("Chrome", "");
        self.toggle(
            v,
            "Let Claude sessions use Chrome",
            "Lets Claude sessions use your Chrome and its logins.",
            |s| s.chrome,
            |s, b| s.chrome = b,
        );
        self.section("Updates", "");
        self.toggle(
            v,
            "Update automatically",
            "Downloads new versions in the background. Switchboard offers a restart when one is ready.",
            |s| !s.updates_off,
            |s, b| s.updates_off = !b,
        );
        let box_n = vstack().gap(6.0).align(Align::Stretch);
        let ctl_n = hstack().gap(8.0).align(Align::Center);
        v.upd.box_ = Some(box_n.clone());
        v.upd.ctl = Some(ctl_n.clone());
        v.draw_update_inline();
        let ver = format!("Switchboard {}", VERSION.trim_start_matches('v'));
        let txt = row_text("Version", &ver);
        txt.add(box_n);
        self.row_with(txt, ctl_n);
    }

    fn appearance(&mut self, v: &mut View) {
        let names = theme_names(self.set.themes.keys());
        let cur_idx = names
            .iter()
            .position(|n| n == &self.set.theme)
            .unwrap_or(0);
        let hub = v.hub.clone();
        let names_sel = names.clone();
        let theme = select(names.clone(), cur_idx as i32).on_select(move |i| {
            if let Some(chosen) = names_sel.get(i as usize).cloned() {
                update_settings(&hub, |s| s.theme = chosen);
            }
        });
        let theme_sync = theme.clone();
        let names_sync = names.clone();
        self.syncs.push(Rc::new(move |set| {
            let idx = names_sync
                .iter()
                .position(|n| n == &set.theme)
                .unwrap_or(0);
            sync_selected(&theme_sync, idx);
        }));
        self.body.add(panel().h(14.0));
        self.row("Theme", "Sets the colors of every window.", theme);
        self.body.add(panel().h(4.0));
        self.theme_grid(v, &names);
        self.share_theme(v);
        self.gallery_themes(v);

        let mut ui_names = vec![sb_uiscript::DEFAULT_NAME.to_string()];
        ui_names.extend(ui_names_in(&self.set));
        let ui_index = {
            let ui_names = ui_names.clone();
            move |set: &Settings| {
                ui_names
                    .iter()
                    .position(|n| n == &set.interface)
                    .unwrap_or(0)
            }
        };
        let ui_names_sel = ui_names.clone();
        let weak_v = v.weak();
        let pick_ui = select(ui_names.clone(), ui_index(&self.set) as i32).on_select(move |i| {
            let name = if i > 0 {
                ui_names_sel.get(i as usize).cloned().unwrap_or_default()
            } else {
                String::new()
            };
            if let Some(vr) = weak_v.upgrade() {
                vr.borrow_mut().use_ui(&name);
            }
        });
        let pick_sync = pick_ui.clone();
        self.syncs.push(Rc::new(move |set| {
            sync_selected(&pick_sync, ui_index(set));
        }));
        self.body.add(panel().h(22.0));
        self.row("Interface", &interface_help(), pick_ui);
        self.row(
            "",
            "Go back to the built-in layout.",
            button("Reset to Default").on_click(v.cb(|v| v.use_ui(""))),
        );
    }

    fn share_theme(&mut self, v: &View) {
        let sv = self.sv.clone();
        let weak_v = v.weak();
        let export = button("Export").on_click(move || {
            if let Some(vr) = weak_v.upgrade() {
                let mut v = vr.borrow_mut();
                let set = v.hub.settings();
                let ts = ThemeSet {
                    theme: &set.theme,
                    themes: &set.themes,
                    looks: &set.theme_looks,
                };
                let res = export_theme(ts, &set.theme).map(|s| s.into_bytes());
                save_export(&sv, &mut v, &set.theme, res);
            }
        });
        self.share(
            v,
            "theme",
            "Save the current theme as a file you can send to someone.",
            export,
        );
    }

    fn share_sprite(&mut self, v: &View, names: &[String]) {
        if names.is_empty() {
            return;
        }
        {
            let mut s = self.sv.borrow_mut();
            if !names.iter().any(|n| n == &s.sprite_out) {
                s.sprite_out = names[0].clone();
            }
        }
        let cur = self.sv.borrow().sprite_out.clone();
        let cur_idx = names.iter().position(|n| n == &cur).unwrap_or(0);
        let sv_pick = self.sv.clone();
        let names_pick = names.to_vec();
        let pick = select(names.to_vec(), cur_idx as i32)
            .on_select(move |i| {
                if let Some(n) = names_pick.get(i as usize) {
                    sv_pick.borrow_mut().sprite_out = n.clone();
                }
            })
            .w(self.ctrl_w() - 80.0);
        let sv_exp = self.sv.clone();
        let weak_v = v.weak();
        let export = button("Export").on_click(move || {
            if let Some(vr) = weak_v.upgrade() {
                let mut v = vr.borrow_mut();
                let name = sv_exp.borrow().sprite_out.clone();
                let set = v.hub.settings();
                let res = export_sprite(&set.sprites, &name).map(|s| s.into_bytes());
                save_export(&sv_exp, &mut v, &name, res);
            }
        });
        self.share(
            v,
            "animation",
            "Save an animation as a file you can send to someone.",
            hstack().gap(8.0).kids([pick, export]),
        );
    }

    fn share(&mut self, v: &View, noun: &str, desc: &str, export: Node) {
        self.body.add(panel().h(10.0));
        self.row(&format!("Export {noun}"), desc, export);
        if WINDOWED.load(Ordering::Relaxed) {
            let sv = self.sv.clone();
            let weak_v = v.weak();
            let title = format!("Import {noun}");
            self.row(
                &format!("Import {noun}"),
                "Pick a file, or drop it on this window.",
                button("Import").on_click(move || {
                    if let Some(vr) = weak_v.upgrade() {
                        let mut v = vr.borrow_mut();
                        choose_import(&sv, &mut v, &title);
                    }
                }),
            );
        } else {
            self.row(
                &format!("Import {noun}"),
                "Drop the file on this window.",
                panel(),
            );
        }
        let (note, note_err, note_tab) = {
            let s = self.sv.borrow();
            (s.note.clone(), s.note_err, s.note_tab.clone())
        };
        if !note.is_empty() && note_tab == self.tab_name {
            let color = if note_err { "$stFail" } else { "$inkDim" };
            self.body
                .add(label(note).font_size(12.0).color(color).wrap());
        }
    }

    fn theme_grid(&mut self, v: &View, names: &[String]) {
        let cols = vec![GridCol::fill(1.0).align(Align::Stretch); self.cols];
        let mut cells = Vec::with_capacity(names.len());
        for name in names {
            let t = theme_tokens_for(&self.set, name);
            let frame = panel().h(THEME_CARD_H).radius(8.0).anchor(A {
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                ..A::default()
            });
            let check = icon(IC_CHECK, 13.0, "$accent").anchor(A {
                right: px(2.0),
                bottom: px(4.0),
                ..A::default()
            });
            let frame_m = frame.clone();
            let check_m = check.clone();
            let name_m = name.clone();
            let mark: Rc<dyn Fn(&Settings)> = Rc::new(move |set: &Settings| {
                let on = set.theme == name_m;
                frame_m.border(if on { "$accent" } else { "$edge" }, if on { 2.0 } else { 1.0 });
                check_m.set_color(if on { "$accent" } else { "#00000000" });
            });
            mark(&self.set);
            self.syncs.push(mark);
            let hub = v.hub.clone();
            let name_pick = name.clone();
            cells.push(panel().h(THEME_CARD_H + 26.0).kids([
                theme_preview(&t).anchor(A {
                    left: px(3.0),
                    right: px(3.0),
                    top: px(3.0),
                    ..A::default()
                }),
                frame,
                label(name.as_str())
                    .font_size(12.0)
                    .color("$inkDim")
                    .anchor(A {
                        left: px(2.0),
                        bottom: px(4.0),
                        ..A::default()
                    }),
                check,
                glass()
                    .hover_fill("$hover")
                    .anchor(fill())
                    .tip(name.as_str())
                    .on_pick(move |_, _, _| {
                        let hub = hub.clone();
                        let n = name_pick.clone();
                        std::thread::spawn(move || {
                            update_settings(&hub, |s| s.theme = n);
                        });
                    }),
            ]));
        }
        self.body
            .add(vstack().pad(4.0).gap(0.0).align(Align::Stretch).kids([
                grid(cols)
                    .col_gap(CARD_GAP)
                    .row_gap(CARD_GAP)
                    .kids(cells),
            ]));
    }

    fn animations(&mut self, v: &View) {
        self.toggle(
            v,
            "Idle animations",
            "",
            |s| !s.idle_off,
            |s, b| s.idle_off = !b,
        );
        self.section(
            "While a session works",
            "One of these plays beside a working session, picked at random from the ones turned on. At least one needs to be enabled.",
        );
        let names = sprite_names(&self.set.sprites);
        let cols = vec![GridCol::fill(1.0).align(Align::Stretch); self.cols];
        let still = reduce_motion();
        let tokens = theme_tokens_for(&self.set, &self.set.theme);
        let mut cells = Vec::with_capacity(names.len());
        for name in &names {
            let (sp, _) = sprite_named(&self.set.sprites, name);
            if let Some(sess) = &v.s {
                let mut urls = vec![sprite_frame(&self.set.sprites, &tokens, name, sp.still)];
                if !still {
                    let v_tokens = theme_tokens_for(&v.set, &v.set.theme);
                    for i in 0..sp.frames {
                        urls.push(sprite_frame(&v.set.sprites, &v_tokens, name, i));
                    }
                }
                sess.preload(urls);
            }
            let img = image(sprite_frame(&self.set.sprites, &tokens, name, sp.still))
                .w((SPRITE_W * 3) as f64)
                .h((SPRITE_H * 3) as f64)
                .anchor(A {
                    center_x: px(0.0),
                    top: px(16.0),
                    ..A::default()
                });
            if !still && sp.frames > 1 {
                let img_a = img.clone();
                let weak_v = v.weak();
                let name_a = name.clone();
                let frames = sp.frames as usize;
                self.sv.borrow_mut().anim_frames.push(Rc::new(move |tick| {
                    if let Some(vr) = weak_v.upgrade() {
                        let v = vr.borrow();
                        let toks = theme_tokens_for(&v.set, &v.set.theme);
                        img_a.set_src(sprite_frame(
                            &v.set.sprites,
                            &toks,
                            &name_a,
                            (tick % frames) as i64,
                        ));
                    }
                }));
            }
            let is_on = sprites_on(&self.set.sprites, &self.set.sprites_off)
                .iter()
                .any(|n| n == name);
            let cb = checkbox("", is_on);
            let cb_t = cb.clone();
            let hub_t = v.hub.clone();
            let name_t = name.clone();
            let toggle: Rc<dyn Fn(bool)> = Rc::new(move |b: bool| {
                let mut kept = true;
                update_settings(&hub_t, |s| {
                    kept = set_sprite_on(&s.sprites, &mut s.sprites_off, &name_t, b);
                });
                if !kept {
                    cb_t.set_checked(true);
                }
            });
            let toggle_cb = toggle.clone();
            cb.on_toggle(move |b| toggle_cb(b));
            let cb_sync = cb.clone();
            let name_sync = name.clone();
            self.syncs.push(Rc::new(move |set| {
                let on = sprites_on(&set.sprites, &set.sprites_off)
                    .iter()
                    .any(|n| n == &name_sync);
                sync_checked(&cb_sync, on);
            }));
            let cb_pick = cb.clone();
            let toggle_pick = toggle.clone();
            cells.push(
                panel()
                    .h(SPRITE_CARD_H)
                    .radius(8.0)
                    .bg("$panelInset")
                    .border("$edgeSoft", 1.0)
                    .clips()
                    .kids([
                        img,
                        cb.anchor(A {
                            left: px(12.0),
                            bottom: px(10.0),
                            ..A::default()
                        }),
                        label(name.as_str())
                            .font_size(13.0)
                            .color("$ink")
                            .anchor(A {
                                left: px(34.0),
                                right: px(12.0),
                                bottom: px(10.0),
                                ..A::default()
                            }),
                        glass()
                            .h(24.0)
                            .anchor(A {
                                left: px(34.0),
                                right: px(12.0),
                                bottom: px(6.0),
                                ..A::default()
                            })
                            .tip(name.as_str())
                            .on_pick(move |_, _, _| {
                                let on = cb_pick.prop_bool("checked").unwrap_or(false);
                                cb_pick.set_checked(!on);
                                toggle_pick(!on);
                            }),
                    ]),
            );
        }
        self.body
            .add(vstack().pad(4.0).gap(0.0).align(Align::Stretch).kids([
                grid(cols)
                    .col_gap(CARD_GAP)
                    .row_gap(CARD_GAP)
                    .kids(cells),
            ]));
        self.share_sprite(v, &names);
        self.gallery_sprites(v);
    }

    fn agents(&mut self, v: &View) {
        let (models, cur) = dispatcher_model_choices(&v.hub);
        let hub = v.hub.clone();
        let models_sel = models.clone();
        let dmodel = select(models, cur as i32).on_select(move |i| {
            let model = if i > 0 {
                models_sel.get(i as usize).cloned().unwrap_or_default()
            } else {
                String::new()
            };
            set_dispatcher_model(&hub, &model);
        });
        let disp_prov = provider_name(provider_or_claude(
            &v.hub.dispatcher.snapshot().meta.provider,
        ));
        self.section("Dispatcher", "");
        self.row(
            "Model",
            &format!("The {disp_prov} model the dispatcher runs on."),
            dmodel,
        );

        self.section(
            "New sessions",
            "New session starts with these. Starting a session saves the choices you made there.",
        );
        let labels: Vec<&'static str> = PROVIDERS.iter().map(|p| provider_name(p)).collect();
        let hub = v.hub.clone();
        let prov = select(labels, index_of(&PROVIDERS, &self.set.provider) as i32).on_select(
            move |i| {
                if let Some(&pr) = PROVIDERS.get(i as usize) {
                    update_settings(&hub, |s| {
                        if pr != s.provider {
                            s.model.clear();
                            s.effort.clear();
                        }
                        s.provider = pr.to_string();
                    });
                }
            },
        );
        self.row("Agent", "The coding agent each new session runs.", prov);

        let mut mnames = vec!["Default".to_string()];
        mnames.extend(hub_models(&v.hub, &self.set.provider));
        if !self.set.model.is_empty() && !mnames.iter().any(|m| m == &self.set.model) {
            mnames.push(self.set.model.clone());
        }
        let m_idx = mnames
            .iter()
            .position(|m| m == &self.set.model)
            .unwrap_or(0);
        let hub = v.hub.clone();
        let mnames_sel = mnames.clone();
        let model = select(mnames.clone(), m_idx as i32).on_select(move |i| {
            update_settings(&hub, |s| {
                s.model = if i > 0 {
                    mnames_sel.get(i as usize).cloned().unwrap_or_default()
                } else {
                    String::new()
                };
                let valid = efforts(&s.provider, &s.model)
                    .is_some_and(|opts| opts.iter().any(|e| e == &s.effort));
                if !valid {
                    s.effort.clear();
                }
            });
        });
        let model_sync = model.clone();
        let mnames_sync = mnames.clone();
        self.syncs.push(Rc::new(move |set| {
            let idx = mnames_sync
                .iter()
                .position(|m| m == &set.model)
                .unwrap_or(0);
            sync_selected(&model_sync, idx);
        }));
        self.row("Model", "Default lets the agent choose.", model);

        if let Some(opts) = efforts(&self.set.provider, &self.set.model) {
            let mut enames = vec!["Default".to_string()];
            enames.extend(opts);
            let e_idx = enames
                .iter()
                .position(|e| e == &self.set.effort)
                .unwrap_or(0);
            let hub = v.hub.clone();
            let enames_sel = enames.clone();
            let effort = select(enames.clone(), e_idx as i32).on_select(move |i| {
                update_settings(&hub, |s| {
                    s.effort = if i > 0 {
                        enames_sel.get(i as usize).cloned().unwrap_or_default()
                    } else {
                        String::new()
                    };
                });
            });
            let effort_sync = effort.clone();
            let enames_sync = enames.clone();
            self.syncs.push(Rc::new(move |set| {
                let idx = enames_sync
                    .iter()
                    .position(|e| e == &set.effort)
                    .unwrap_or(0);
                sync_selected(&effort_sync, idx);
            }));
            self.row(
                "Effort",
                "How hard the model thinks before it answers.",
                effort,
            );
        } else {
            self.row(
                "Effort",
                &format!("{} has no effort setting.", provider_name(&self.set.provider)),
                panel().w(1.0).h(26.0),
            );
        }

        let mode_index = |set: &Settings| {
            let m = if set.mode.is_empty() { "default" } else { &set.mode };
            index_of(&MODES, m)
        };
        let hub = v.hub.clone();
        let mode = select(MODE_LABELS, mode_index(&self.set) as i32).on_select(move |i| {
            if let Some(&m) = MODES.get(i as usize) {
                update_settings(&hub, |s| s.mode = m.to_string());
            }
        });
        let mode_sync = mode.clone();
        self.syncs.push(Rc::new(move |set| {
            sync_selected(&mode_sync, mode_index(set));
        }));
        self.row("Permissions", "What a session may do before it asks you.", mode);

        let rule_index = |set: &Settings| index_of(&WORKTREE_RULES, worktree_rule(&set.worktrees));
        let hub = v.hub.clone();
        let rule = select(WORKTREE_RULE_LABELS, rule_index(&self.set) as i32).on_select(move |i| {
            if let Some(&r) = WORKTREE_RULES.get(i as usize) {
                update_settings(&hub, |s| s.worktrees = r.to_string());
            }
        });
        let rule_sync = rule.clone();
        self.syncs.push(Rc::new(move |set| {
            sync_selected(&rule_sync, rule_index(set));
        }));
        self.row(
            "New sessions use a worktree",
            &format!(
                r#"Applies when a start does not choose. Choosing in New session does not change it. A {POLICY_FILE} in a repo overrides it there with {{"worktree": {{"use": "never"}}}}, "always" or "whenBusy"."#
            ),
            rule,
        );
        let approved_n = self.set.approved_folders.len();
        if approved_n > 0 {
            let hub = v.hub.clone();
            self.row(
                "Approved folders",
                &format!("The dispatcher may start sessions in {approved_n} folders you allowed without asking again."),
                button("Forget").on_click(move || {
                    update_settings(&hub, |s| s.approved_folders.clear());
                }),
            );
        }

        self.section(
            "Limits",
            &format!(
                "Codex and Gemini sessions report no cost, so the goal spend cap cannot count them. A {POLICY_FILE} in a repo can lower these limits and the allowed permission modes for sessions there, but not raise them."
            ),
        );
        let cap_name = |set: &Settings| {
            let c = session_cap(set.no_session_cap, set.session_cap);
            if c > 0 {
                c.to_string()
            } else {
                "No cap".to_string()
            }
        };
        let mut cap_names: Vec<String> = SESSION_CAP_CHOICES.iter().map(|c| c.to_string()).collect();
        let cur_cap = cap_name(&self.set);
        if cur_cap != "No cap" && !cap_names.iter().any(|c| c == &cur_cap) {
            cap_names.push(cur_cap.clone());
        }
        cap_names.push("No cap".to_string());
        let cap_idx = cap_names.iter().position(|c| c == &cur_cap).unwrap_or(0);
        let hub = v.hub.clone();
        let cap_names_sel = cap_names.clone();
        let sess_cap = select(cap_names.clone(), cap_idx as i32).on_select(move |i| {
            if let Some(lbl) = cap_names_sel.get(i as usize) {
                let parsed = lbl.parse::<i64>();
                update_settings(&hub, |s| {
                    s.no_session_cap = parsed.is_err();
                    s.session_cap = parsed.unwrap_or(0).max(0);
                });
            }
        });
        let sess_cap_sync = sess_cap.clone();
        let cap_names_sync = cap_names;
        self.syncs.push(Rc::new(move |set| {
            let want = cap_name(set);
            let idx = cap_names_sync.iter().position(|c| c == &want).unwrap_or(0);
            sync_selected(&sess_cap_sync, idx);
        }));
        self.row(
            "Running sessions",
            "The most sessions the dispatcher runs at once, counting those working or waiting on you. Past it, a new session waits and starts when one finishes. Sessions you start yourself do not wait.",
            sess_cap,
        );

        let goal_name = |set: &Settings| {
            if set.goal_cap_usd > 0.0 {
                format!("${}", format_go_g(set.goal_cap_usd))
            } else {
                "No cap".to_string()
            }
        };
        let mut goal_names = vec!["No cap".to_string()];
        for c in GOAL_CAP_CHOICES {
            goal_names.push(format!("${}", format_go_g(c)));
        }
        let cur_goal = goal_name(&self.set);
        if !goal_names.iter().any(|g| g == &cur_goal) {
            goal_names.push(cur_goal.clone());
        }
        let goal_idx = goal_names.iter().position(|g| g == &cur_goal).unwrap_or(0);
        let hub = v.hub.clone();
        let goal_names_sel = goal_names.clone();
        let goal_cap = select(goal_names.clone(), goal_idx as i32).on_select(move |i| {
            if let Some(lbl) = goal_names_sel.get(i as usize) {
                let usd = lbl.trim_start_matches('$').parse::<f64>().unwrap_or(0.0);
                update_settings(&hub, |s| s.goal_cap_usd = usd);
            }
        });
        let goal_cap_sync = goal_cap.clone();
        let goal_names_sync = goal_names;
        self.syncs.push(Rc::new(move |set| {
            let want = goal_name(set);
            let idx = goal_names_sync.iter().position(|g| g == &want).unwrap_or(0);
            sync_selected(&goal_cap_sync, idx);
        }));
        self.row(
            "Goal spend cap",
            "When a goal's known cost reaches this, the dispatcher cannot start or message its sessions. Your own messages still go through.",
            goal_cap,
        );
    }

    fn gallery(&mut self, v: &View, note: &str) -> Option<Gallery> {
        if DEMO_RUN.load(Ordering::Relaxed) || v.hub.demo.load(Ordering::Relaxed) {
            return None;
        }
        self.section("Gallery", note);
        let (g, loading, err) = gallery_now();
        if err.is_some() && !loading && g.is_none() {
            let msg = err.unwrap_or_default();
            let pv = v.pinned();
            let sv_id = Rc::as_ptr(&self.sv) as usize;
            self.row(
                "",
                &msg,
                button("Try again").on_click(move || {
                    let pv = pv.clone();
                    load_gallery(true, move || gallery_loaded_cb(pv, sv_id));
                }),
            );
            return None;
        }
        if g.is_none() {
            let pv = v.pinned();
            let sv_id = Rc::as_ptr(&self.sv) as usize;
            load_gallery(false, move || gallery_loaded_cb(pv, sv_id));
            self.body
                .add(label("Loading the gallery.").font_size(12.0).color("$inkFaint"));
            return None;
        }
        let g = g?;
        if g.themes.is_empty() && g.sprites.is_empty() {
            self.body
                .add(label("The gallery is empty.").font_size(12.0).color("$inkFaint"));
        }
        Some(g)
    }

    fn gallery_cards(&mut self, cells: Vec<Node>) {
        let cols = vec![GridCol::fill(1.0).align(Align::Stretch); self.cols];
        self.body
            .add(vstack().pad(4.0).gap(0.0).align(Align::Stretch).kids([
                grid(cols)
                    .col_gap(CARD_GAP)
                    .row_gap(CARD_GAP)
                    .kids(cells),
            ]));
    }

    fn gallery_themes(&mut self, v: &View) {
        let Some(g) = self.gallery(
            v,
            "Themes people have shared. Click one to try it on this window, and install the ones you like.",
        ) else {
            return;
        };
        if g.themes.is_empty() {
            return;
        }
        let mut cells = Vec::with_capacity(g.themes.len());
        for t in g.themes {
            let frame = panel().h(THEME_CARD_H).radius(8.0).anchor(A {
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                ..A::default()
            });
            let frame_m = frame.clone();
            let sv_m = self.sv.clone();
            let tid = t.meta.id.clone();
            let mark: Rc<dyn Fn()> = Rc::new(move || {
                let on = sv_m.borrow().preview == tid;
                frame_m.border(if on { "$accent" } else { "$edge" }, if on { 2.0 } else { 1.0 });
            });
            mark();
            self.previews.push(mark);

            let sv_p = self.sv.clone();
            let weak_v_p = v.weak();
            let t_pick = t.clone();

            let sv_i = self.sv.clone();
            let weak_v_i = v.weak();
            let t_inst = t.clone();
            let installed = theme_installed(&self.set.themes, &self.set.theme_looks, &t);

            cells.push(panel().h(THEME_CARD_H + GALLERY_TEXT_H + 8.0).kids([
                theme_preview(&t.def.tokens).anchor(A {
                    left: px(3.0),
                    right: px(3.0),
                    top: px(3.0),
                    ..A::default()
                }),
                frame,
                glass()
                    .hover_fill("$hover")
                    .anchor(A {
                        left: px(0.0),
                        right: px(0.0),
                        top: px(0.0),
                        bottom: px(GALLERY_TEXT_H + 8.0),
                        ..A::default()
                    })
                    .tip(&t.def.name)
                    .on_pick(move |_, _, _| {
                        if let Some(vr) = weak_v_p.upgrade() {
                            toggle_preview(&sv_p, &mut vr.borrow_mut(), &t_pick);
                        }
                    }),
                gallery_byline(&t.def.name, &t.meta.author, 2.0, 0.0, installed, move || {
                    if let Some(vr) = weak_v_i.upgrade() {
                        let mut v = vr.borrow_mut();
                        sv_i.borrow_mut().preview.clear();
                        save_theme(&v.hub, t_inst.def.clone());
                        note_share_on(
                            &sv_i,
                            &mut v,
                            "Appearance",
                            &format!("Installed {}.", t_inst.def.name),
                            None,
                        );
                    }
                }),
            ]));
        }
        self.gallery_cards(cells);
    }

    fn gallery_sprites(&mut self, v: &View) {
        let Some(g) = self.gallery(
            v,
            "Animations people have shared. Install one to add it to the ones above.",
        ) else {
            return;
        };
        if g.sprites.is_empty() {
            return;
        }
        let still = reduce_motion();
        let mut cells = Vec::with_capacity(g.sprites.len());
        for sp in g.sprites {
            let mut set = self.set.clone();
            set.sprites.insert(sp.name.clone(), sp.def.clone());
            let tokens = theme_tokens_for(&set, &set.theme);
            let n = sp.def.frames.len();
            let img = image(sprite_frame(&set.sprites, &tokens, &sp.name, sp.def.still))
                .w((SPRITE_W * 3) as f64)
                .h((SPRITE_H * 3) as f64)
                .anchor(A {
                    center_x: px(0.0),
                    top: px(16.0),
                    ..A::default()
                });
            if !still && n > 1 {
                if let Some(sess) = &v.s {
                    let urls: Vec<String> = (0..n)
                        .map(|i| sprite_frame(&set.sprites, &tokens, &sp.name, i as i64))
                        .collect();
                    sess.preload(urls);
                }
                let img_a = img.clone();
                let set_a = set.clone();
                let name_a = sp.name.clone();
                self.sv.borrow_mut().anim_frames.push(Rc::new(move |tick| {
                    let toks = theme_tokens_for(&set_a, &set_a.theme);
                    img_a.set_src(sprite_frame(
                        &set_a.sprites,
                        &toks,
                        &name_a,
                        (tick % n) as i64,
                    ));
                }));
            }
            let installed = sprite_installed(&self.set.sprites, &sp);
            let sv_i = self.sv.clone();
            let weak_v_i = v.weak();
            let sp_name = sp.name.clone();
            let sp_def = sp.def.clone();
            cells.push(
                panel()
                    .h(SPRITE_CARD_H + GALLERY_TEXT_H - 24.0)
                    .radius(8.0)
                    .bg("$panelInset")
                    .border("$edgeSoft", 1.0)
                    .clips()
                    .kids([
                        img,
                        gallery_byline(
                            &sp.name,
                            &sp.meta.author,
                            12.0,
                            10.0,
                            installed,
                            move || {
                                if let Some(vr) = weak_v_i.upgrade() {
                                    let mut v = vr.borrow_mut();
                                    save_sprite(&v.hub, &sp_name, sp_def.clone());
                                    note_share_on(
                                        &sv_i,
                                        &mut v,
                                        "Animations",
                                        &format!("Installed {sp_name} and turned it on."),
                                        None,
                                    );
                                }
                            },
                        ),
                    ]),
            );
        }
        self.gallery_cards(cells);
    }

    // ---- link.go settings cards ----

    fn linked(&mut self, v: &mut View, tab: &str) {
        let kind = match tab {
            "Appearance" => "theme",
            "Animations" => "animation",
            _ => return,
        };
        let Some(id) = self.link_for(kind) else {
            return;
        };
        self.body.add(panel().h(10.0));
        let (g, _, _) = gallery_now();
        match g {
            None => self.link_missing(kind, &id),
            Some(g) if kind == "theme" => self.linked_theme(v, &g),
            Some(g) => self.linked_sprite(v, &g),
        }
    }

    fn link_for(&self, kind: &str) -> Option<String> {
        let s = self.sv.borrow();
        let l = s.link.as_ref()?;
        if l.kind != kind {
            return None;
        }
        Some(l.id.clone())
    }

    fn link_missing(&mut self, what: &str, id: &str) {
        let (g, loading, err) = gallery_now();
        let text = if g.is_none() && err.is_some() && !loading {
            format!(
                "Could not load the gallery to find the {what} {:?}: {}",
                id,
                err.unwrap_or_default()
            )
        } else if loading {
            format!("Looking for the {what} {:?} in the gallery.", id)
        } else {
            format!("The link names the {what} {:?}, which is not in the gallery.", id)
        };
        self.body
            .add(label(text).font_size(12.0).color("$inkDim").wrap());
        self.body.add(panel().h(12.0));
    }

    fn linked_card(&mut self, preview: Node, h: f64, byline: Node) {
        self.body.add(
            label("From a link")
                .font_size(12.0)
                .weight(600)
                .color("$inkDim")
                .h(24.0),
        );
        self.body.add(
            panel()
                .h(h + GALLERY_TEXT_H + 24.0)
                .radius(8.0)
                .bg("$panelAlt")
                .border("$accent", 2.0)
                .kids([preview, byline]),
        );
        self.body.add(panel().h(16.0));
    }

    fn linked_theme(&mut self, v: &mut View, g: &Gallery) {
        let Some(id) = self.link_for("theme") else {
            return;
        };
        let Some(t) = g.themes.iter().find(|t| t.meta.id == id).cloned() else {
            self.link_missing("theme", &id);
            return;
        };
        let should_preview = {
            let mut s = self.sv.borrow_mut();
            if !s.link_previewed {
                s.link_previewed = true;
                s.preview != t.meta.id
            } else {
                false
            }
        };
        if should_preview {
            toggle_preview(&self.sv, v, &t);
        }
        let installed = theme_installed(&self.set.themes, &self.set.theme_looks, &t);
        let sv_i = self.sv.clone();
        let weak_v = v.weak();
        let t_inst = t.clone();
        let preview = theme_preview(&t.def.tokens).anchor(A {
            left: px(12.0),
            right: px(12.0),
            top: px(12.0),
            ..A::default()
        });
        let byline = gallery_byline(&t.def.name, &t.meta.author, 12.0, 10.0, installed, move || {
            if let Some(vr) = weak_v.upgrade() {
                let mut v = vr.borrow_mut();
                {
                    let mut s = sv_i.borrow_mut();
                    s.preview.clear();
                    s.link = None;
                }
                save_theme(&v.hub, t_inst.def.clone());
                note_share_on(
                    &sv_i,
                    &mut v,
                    "Appearance",
                    &format!("Installed {}.", t_inst.def.name),
                    None,
                );
            }
        });
        self.linked_card(preview, THEME_CARD_H, byline);
    }

    fn linked_sprite(&mut self, v: &View, g: &Gallery) {
        let Some(id) = self.link_for("animation") else {
            return;
        };
        let Some(sp) = g.sprites.iter().find(|sp| sp.meta.id == id).cloned() else {
            self.link_missing("animation", &id);
            return;
        };
        let mut set = self.set.clone();
        set.sprites.insert(sp.name.clone(), sp.def.clone());
        let tokens = theme_tokens_for(&set, &set.theme);
        let img = image(sprite_frame(&set.sprites, &tokens, &sp.name, sp.def.still))
            .w((SPRITE_W * 3) as f64)
            .h((SPRITE_H * 3) as f64)
            .anchor(A {
                center_x: px(0.0),
                top: px(16.0),
                ..A::default()
            });
        let n = sp.def.frames.len();
        if n > 1 && !reduce_motion() {
            if let Some(sess) = &v.s {
                let urls: Vec<String> = (0..n)
                    .map(|i| sprite_frame(&set.sprites, &tokens, &sp.name, i as i64))
                    .collect();
                sess.preload(urls);
            }
            let img_a = img.clone();
            let set_a = set.clone();
            let name_a = sp.name.clone();
            self.sv.borrow_mut().anim_frames.push(Rc::new(move |tick| {
                let toks = theme_tokens_for(&set_a, &set_a.theme);
                img_a.set_src(sprite_frame(
                    &set_a.sprites,
                    &toks,
                    &name_a,
                    (tick % n) as i64,
                ));
            }));
        }
        let installed = sprite_installed(&self.set.sprites, &sp);
        let sv_i = self.sv.clone();
        let weak_v = v.weak();
        let sp_name = sp.name.clone();
        let sp_def = sp.def.clone();
        let byline = gallery_byline(&sp.name, &sp.meta.author, 12.0, 10.0, installed, move || {
            if let Some(vr) = weak_v.upgrade() {
                let mut v = vr.borrow_mut();
                sv_i.borrow_mut().link = None;
                save_sprite(&v.hub, &sp_name, sp_def.clone());
                note_share_on(
                    &sv_i,
                    &mut v,
                    "Animations",
                    &format!("Installed {sp_name} and turned it on."),
                    None,
                );
            }
        });
        self.linked_card(img, SPRITE_CARD_H - 24.0, byline);
    }
}

/// Port of Go `themePreview(t)` (settings_view.go).
pub fn theme_preview(t: &Tokens) -> Node {
    let get = |k: &str| t.get(k).map(String::as_str).unwrap_or("");
    let tile = |dot: &str| {
        panel()
            .fill(1.0)
            .bg(get("panel"))
            .radius(4.0)
            .border(get("edgeSoft"), 1.0)
            .kids([
                panel().w(6.0).h(6.0).radius(3.0).bg(get(dot)).anchor(A {
                    left: px(7.0),
                    top: px(8.0),
                    ..A::default()
                }),
                panel().h(4.0).radius(2.0).bg(get("ink")).anchor(A {
                    left: px(18.0),
                    right: px(12.0),
                    top: px(9.0),
                    ..A::default()
                }),
                panel().h(3.0).radius(2.0).bg(get("inkFaint")).anchor(A {
                    left: px(7.0),
                    right: px(20.0),
                    top: px(21.0),
                    ..A::default()
                }),
                panel().h(3.0).radius(2.0).bg(get("inkFaint")).anchor(A {
                    left: px(7.0),
                    right: px(30.0),
                    top: px(29.0),
                    ..A::default()
                }),
            ])
    };
    panel()
        .h(THEME_CARD_H - 6.0)
        .radius(6.0)
        .bg(get("bg"))
        .clips()
        .kids([
            panel().h(12.0).bg(get("titlebar")).anchor(A {
                left: px(0.0),
                right: px(0.0),
                top: px(0.0),
                ..A::default()
            }),
            panel()
                .w(18.0)
                .h(4.0)
                .radius(2.0)
                .bg(get("accent"))
                .anchor(A {
                    right: px(8.0),
                    top: px(4.0),
                    ..A::default()
                }),
            hstack()
                .gap(6.0)
                .align(Align::Stretch)
                .anchor(A {
                    left: px(8.0),
                    right: px(8.0),
                    top: px(20.0),
                    bottom: px(8.0),
                    ..A::default()
                })
                .kids([tile("stWork"), tile("stNeed"), tile("stReady")]),
        ])
}

/// Port of Go `galleryByline(name, author, inset, bottom, installed, get)` (settings_view.go).
pub fn gallery_byline(
    name: &str,
    author: &str,
    inset: f64,
    bottom: f64,
    installed: bool,
    get: impl Fn() + 'static,
) -> Node {
    const ROOM: f64 = 78.0;
    let action = if installed {
        label("Installed").font_size(12.0).color("$inkFaint")
    } else {
        button("Install").on_click(get)
    };
    panel()
        .h(GALLERY_TEXT_H)
        .anchor(A {
            left: px(inset),
            right: px(inset),
            bottom: px(bottom),
            ..A::default()
        })
        .kids([
            label(name).font_size(12.0).color("$ink").anchor(A {
                left: px(0.0),
                right: px(ROOM),
                top: px(2.0),
                ..A::default()
            }),
            label(format!("by {author}"))
                .font_size(11.0)
                .color("$inkFaint")
                .anchor(A {
                    left: px(0.0),
                    right: px(ROOM),
                    top: px(19.0),
                    ..A::default()
                }),
            action.anchor(A {
                right: px(0.0),
                center_y: px(0.0),
                ..A::default()
            }),
        ])
}

fn format_go_g(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

// ---------------------------------------------------------------- SettingsView operations

fn gallery_loaded_cb(pv: Option<caution::Pinned<crate::view::ViewRef>>, sv_id: usize) {
    let Some(pv) = pv else { return };
    pv.update(move |vr| {
        let mut v = vr.borrow_mut();
        if let Some(sv) = v.settings.get::<SettingsView>() {
            if Rc::as_ptr(&sv) as usize == sv_id {
                show_settings(&sv, &mut v);
            }
        }
    });
}

fn side_row(sv: &Rc<RefCell<SettingsView>>, v: &View, i: usize, t: SettingsTab) -> Node {
    let (on, slim) = {
        let s = sv.borrow();
        (i == s.tab, s.slim)
    };
    let (ink, glyph, weight, bg) = if on {
        ("$ink", "$accent", 600, "$control")
    } else {
        ("$inkDim", "$inkFaint", 500, "")
    };
    let key = format!("{MOD_LABEL}{}", i + 1);
    let row = panel().h(32.0).radius(6.0);
    if !bg.is_empty() {
        row.bg(bg);
    }
    if slim {
        row.kids([icon(t.icon, 16.0, glyph).anchor(A {
            center_x: px(0.0),
            center_y: px(0.0),
            ..A::default()
        })]);
    } else {
        row.kids([
            icon(t.icon, 15.0, glyph).anchor(A {
                left: px(10.0),
                center_y: px(0.0),
                ..A::default()
            }),
            label(t.name)
                .font_size(13.0)
                .weight(weight)
                .color(ink)
                .anchor(A {
                    left: px(34.0),
                    center_y: px(0.0),
                    ..A::default()
                }),
            label(&key)
                .font_size(11.0)
                .mono()
                .color("$inkFaint")
                .anchor(A {
                    right: px(10.0),
                    center_y: px(0.0),
                    ..A::default()
                }),
        ]);
    }
    let sv_p = sv.clone();
    let weak_v = v.weak();
    row.kids([glass()
        .hover_fill("$hover")
        .anchor(fill())
        .tip(format!("{}  ·  {key}", t.name))
        .on_pick(move |_, _, _| {
            if let Some(vr) = weak_v.upgrade() {
                pick_settings_tab(&sv_p, &mut vr.borrow_mut(), i);
            }
        })])
}

pub fn layout_settings(sv: &Rc<RefCell<SettingsView>>, v: &mut View) {
    let (side_w, dlg) = {
        let mut s = sv.borrow_mut();
        s.slim = s.w < SET_SLIM_BELOW;
        s.dialog.clear();
        s.side = vstack().gap(2.0).align(Align::Stretch).no_fade().anchor(A {
            left: px(8.0),
            right: px(8.0),
            top: px(10.0),
            ..A::default()
        });
        s.rows.clear();
        (s.side_w(), s.dialog.clone())
    };
    let mut rows = Vec::with_capacity(SETTINGS_TABS.len());
    let side_node = sv.borrow().side.clone();
    for (i, &t) in SETTINGS_TABS.iter().enumerate() {
        let row = side_row(sv, v, i, t);
        side_node.add(row.clone());
        rows.push(row);
    }
    let pane_box = panel().no_fade().anchor(A {
        left: px(side_w + 1.0),
        right: px(0.0),
        top: px(0.0),
        bottom: px(SET_FOOT_H),
        ..A::default()
    });
    {
        let mut s = sv.borrow_mut();
        s.rows = rows;
        s.pane_box = pane_box.clone();
        s.scroll = None;
    }
    dlg.kids([
        panel()
            .w(side_w)
            .bg("$panelAlt")
            .radius_corners(0.0, 0.0, 0.0, 8.0)
            .anchor(A {
                left: px(0.0),
                top: px(0.0),
                bottom: px(0.0),
                ..A::default()
            })
            .kids([side_node]),
        panel().w(1.0).bg("$edgeSoft").anchor(A {
            left: px(side_w),
            top: px(0.0),
            bottom: px(0.0),
            ..A::default()
        }),
        pane_box,
        panel().h(1.0).bg("$edgeSoft").anchor(A {
            left: px(side_w + 1.0),
            right: px(0.0),
            bottom: px(SET_FOOT_H),
            ..A::default()
        }),
        button("Done")
            .primary()
            .anchor(A {
                right: px(20.0),
                bottom: px(14.0),
                ..A::default()
            })
            .on_click(v.cb(View::close_dialog)),
    ]);
    show_settings(sv, v);
}

pub fn pick_settings_tab(sv: &Rc<RefCell<SettingsView>>, v: &mut View, i: usize) {
    if i >= SETTINGS_TABS.len() || sv.borrow().tab == i {
        return;
    }
    sv.borrow_mut().tab = i;
    end_preview(sv, v);
    let name = SETTINGS_TABS[i].name.to_string();
    let hub = v.hub.clone();
    std::thread::spawn(move || {
        update_settings(&hub, |set| set.settings_tab = name);
    });
    let side_node = {
        let mut s = sv.borrow_mut();
        s.side.clear();
        s.rows.clear();
        s.side.clone()
    };
    let mut rows = Vec::with_capacity(SETTINGS_TABS.len());
    for (k, &t) in SETTINGS_TABS.iter().enumerate() {
        let row = side_row(sv, v, k, t);
        side_node.add(row.clone());
        rows.push(row);
    }
    {
        let mut s = sv.borrow_mut();
        s.rows = rows;
        s.pane_box.clear();
        s.scroll = None;
    }
    show_settings(sv, v);
}

pub fn show_settings(sv: &Rc<RefCell<SettingsView>>, v: &mut View) {
    let (tab_name, w, side_w, cols) = {
        let mut s = sv.borrow_mut();
        s.anim_gen += 1;
        s.anim_frames.clear();
        s.cols = s.columns();
        (SETTINGS_TABS[s.tab].name, s.w, s.side_w(), s.cols)
    };
    let set = v.hub.settings();
    let shape = pane_shape(v, tab_name, &set);
    sv.borrow_mut().shape = shape;

    let body = vstack().gap(0.0).align(Align::Stretch).anchor(A {
        left: px(SET_PAD),
        right: px(SET_PAD),
        top: px(22.0),
        ..A::default()
    });
    body.add(label(tab_name).font_size(18.0).weight(650).h(28.0));

    let mut pane = SettingsPane {
        sv: sv.clone(),
        set: set.clone(),
        body: body.clone(),
        syncs: Vec::new(),
        previews: Vec::new(),
        w,
        side_w,
        cols,
        tab_name,
    };
    pane.linked(v, tab_name);
    pane.build(v, tab_name);
    pane.body.add(panel().h(24.0));

    let sc = {
        let mut s = sv.borrow_mut();
        s.pane = Some(SettingsPaneState {
            set: pane.set,
            body: pane.body.clone(),
            syncs: pane.syncs,
            previews: pane.previews,
        });
        if let Some(sc) = &s.scroll {
            sc.clone()
        } else {
            let sc = s.pane_box.add(scroll().anchor(fill()));
            s.scroll = Some(sc.clone());
            sc
        }
    };
    sc.set_kids([body]);
    animate_settings(sv, v);
}

pub fn refresh_settings(sv: &Rc<RefCell<SettingsView>>, v: &mut View, set: &Settings) {
    let (tab_name, cur_shape) = {
        let s = sv.borrow();
        (SETTINGS_TABS[s.tab].name, s.shape.clone())
    };
    if pane_shape(v, tab_name, set) != cur_shape {
        show_settings(sv, v);
        return;
    }
    let syncs: Vec<Rc<dyn Fn(&Settings)>> = {
        let mut s = sv.borrow_mut();
        if let Some(p) = &mut s.pane {
            p.set = set.clone();
            p.syncs.clone()
        } else {
            return;
        }
    };
    for sync in syncs {
        sync(set);
    }
}

pub fn fit_settings(sv: &Rc<RefCell<SettingsView>>, v: &mut View) {
    let (w, h) = settings_size(v.body_size().0, v.body_size().1);
    let relayout = {
        let mut s = sv.borrow_mut();
        if w == s.w && h == s.h {
            return;
        }
        s.w = w;
        s.h = h;
        s.dialog.card_size(w, h);
        s.slim != (w < SET_SLIM_BELOW) || s.cols != s.columns()
    };
    if relayout {
        layout_settings(sv, v);
    }
}

pub fn close_settings(sv: &Rc<RefCell<SettingsView>>, v: &mut View) {
    sv.borrow_mut().anim_gen += 1;
    end_preview(sv, v);
    v.settings.clear();
}

pub fn end_preview(sv: &Rc<RefCell<SettingsView>>, v: &mut View) {
    let had = {
        let mut s = sv.borrow_mut();
        if !s.preview.is_empty() {
            s.preview.clear();
            true
        } else {
            false
        }
    };
    if had {
        let set = v.set.clone();
        v.apply_theme(&set);
        sv.borrow().mark_preview();
    }
}

pub fn toggle_preview(sv: &Rc<RefCell<SettingsView>>, v: &mut View, t: &GalleryTheme) {
    if sv.borrow().preview == t.meta.id {
        end_preview(sv, v);
        return;
    }
    sv.borrow_mut().preview = t.meta.id.clone();
    let mut set = v.set.clone();
    let key = format!("gallery:{}", t.meta.id);
    set.themes.insert(key.clone(), t.def.tokens.clone());
    set.theme_looks.insert(key.clone(), t.def.look.clone());
    set.theme = key;
    v.apply_theme(&set);
    sv.borrow().mark_preview();
}

fn animate_settings(sv: &Rc<RefCell<SettingsView>>, v: &View) {
    let (has_frames, gen) = {
        let s = sv.borrow();
        (!s.anim_frames.is_empty(), s.anim_gen)
    };
    if !has_frames || v.s.is_none() {
        return;
    }
    let Some(later) = v.later() else { return };
    fn step(
        sv: Rc<RefCell<SettingsView>>,
        sess: caution::Session,
        later: crate::view::LaterFn,
        gen: u64,
        tick: usize,
    ) {
        let sv_c = sv.clone();
        let sess_c = sess.clone();
        let later_c = later.clone();
        later(
            BUSY_FRAME,
            Box::new(move || {
                let frames = {
                    let s = sv_c.borrow();
                    if s.anim_gen != gen {
                        return;
                    }
                    s.anim_frames.clone()
                };
                let next_tick = if sess_c.visible() {
                    let t = tick + 1;
                    for f in &frames {
                        f(t);
                    }
                    t
                } else {
                    tick
                };
                step(sv_c, sess_c, later_c, gen, next_tick);
            }),
        );
    }
    if let Some(sess) = v.s.clone() {
        step(sv.clone(), sess, later, gen, 0);
    }
}

pub fn choose_import(sv: &Rc<RefCell<SettingsView>>, v: &mut View, title: &str) {
    let sv_c = sv.clone();
    choose_file(sv, v, title, "", false, Rc::new(move |v, path| {
        match std::fs::read(&path) {
            Err(err) => note_share(&sv_c, v, "", Some(&err.to_string())),
            Ok(data) => import_file(&sv_c, v, &data),
        }
    }));
}

pub fn save_export(
    sv: &Rc<RefCell<SettingsView>>,
    v: &mut View,
    title: &str,
    data: Result<Vec<u8>, String>,
) {
    let name = share_file_name(title);
    match data {
        Err(err) => {
            note_share(sv, v, &format!("Downloaded {name}."), Some(&err));
        }
        Ok(bytes) if !WINDOWED.load(Ordering::Relaxed) => {
            if let Some(sess) = &v.s {
                sess.save_file(&name, &bytes);
            }
            note_share(sv, v, &format!("Downloaded {name}."), None);
        }
        Ok(bytes) => {
            let sv_c = sv.clone();
            choose_file(
                sv,
                v,
                &format!("Export {title}"),
                &name,
                true,
                Rc::new(move |v, path| {
                    let err = std::fs::write(&path, &bytes).err().map(|e| e.to_string());
                    note_share(&sv_c, v, &format!("Saved {path}."), err.as_deref());
                }),
            );
        }
    }
}

fn choose_file(
    sv: &Rc<RefCell<SettingsView>>,
    v: &mut View,
    title: &str,
    name: &str,
    save: bool,
    done: Rc<dyn Fn(&mut View, String)>,
) {
    if !HAS_FILE_DIALOG {
        // Fallback when OS file dialog is unavailable (e.g. Linux headless / web).
        let title_s = title.to_string();
        let name_s = name.to_string();
        let field = caution::text_field(&name_s).placeholder("File path");
        let field_c = field.clone();
        let weak_v = v.weak();
        let done_c = done.clone();
        let ok_label = if save { "Save" } else { "Open" };
        let dlg = dialog(&title_s).card_size(460.0, 180.0).kids([
            field.anchor(A {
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
                    button("Cancel").on_click(v.cb(View::open_settings)),
                    button(ok_label).primary().on_click(move || {
                        let path = crate::view::value_of(&field_c).trim().to_string();
                        if let Some(vr) = weak_v.upgrade() {
                            let mut v = vr.borrow_mut();
                            v.open_settings();
                            if !path.is_empty() {
                                done_c(&mut v, path);
                            }
                        }
                    }),
                ]),
        ]);
        v.show_dialog(dlg);
        return;
    }
    let Some(sess) = v.s.clone() else { return };
    let title_s = title.to_string();
    let name_s = name.to_string();
    let pinned_done = sess.pin((v.weak(), sv.clone(), done));
    std::thread::spawn(move || {
        let res = if save {
            sb_platform::choose_save_file(&title_s, &name_s)
        } else {
            sb_platform::choose_file(&title_s)
        };
        pinned_done.update(move |(weak_v, sv, done)| {
            let Some(vr) = weak_v.upgrade() else { return };
            let mut v = vr.borrow_mut();
            if !v.settings.ptr_eq(sv) {
                return;
            }
            match res {
                Err(err) => note_share(sv, &mut v, "", Some(&err.to_string())),
                Ok(path) if !path.is_empty() => done(&mut v, path),
                Ok(_) => {}
            }
        });
    });
}

/// Port of Go `(s *settingsView) importFile(data)` (settings_view.go).
pub fn import_file(sv: &Rc<RefCell<SettingsView>>, v: &mut View, data: &[u8]) {
    let keys: HashMap<String, serde_json::Value> =
        serde_json::from_slice(data).unwrap_or_default();
    let has_frames = keys.contains_key("frames");
    let has_colors = keys.contains_key("colors");
    if !has_frames && !has_colors {
        note_share(
            sv,
            v,
            "",
            Some(r#"not a theme or animation file: it has no "colors" or "frames""#),
        );
        return;
    }
    if has_frames {
        match parse_sprite_file(data) {
            Err(err) => note_share_on(sv, v, "Animations", "", Some(&err)),
            Ok((title, def)) => {
                save_sprite(&v.hub, &title, def);
                note_share_on(
                    sv,
                    v,
                    "Animations",
                    &format!("Imported {title} and turned it on."),
                    None,
                );
            }
        }
        return;
    }
    let set = v.hub.settings();
    let ts = ThemeSet {
        theme: &set.theme,
        themes: &set.themes,
        looks: &set.theme_looks,
    };
    match parse_theme_file(ts, data) {
        Err(err) => note_share_on(sv, v, "Appearance", "", Some(&err)),
        Ok(t) => {
            let name = t.name.clone();
            save_theme(&v.hub, t);
            note_share_on(sv, v, "Appearance", &format!("Imported {name}."), None);
        }
    }
}

pub fn note_share(sv: &Rc<RefCell<SettingsView>>, v: &mut View, msg: &str, err: Option<&str>) {
    let tab = SETTINGS_TABS[sv.borrow().tab].name;
    note_share_on(sv, v, tab, msg, err);
}

pub fn note_share_on(
    sv: &Rc<RefCell<SettingsView>>,
    v: &mut View,
    tab: &str,
    msg: &str,
    err: Option<&str>,
) {
    let cur_tab = {
        let mut s = sv.borrow_mut();
        s.note = err.unwrap_or(msg).to_string();
        s.note_err = err.is_some();
        s.note_tab = tab.to_string();
        SETTINGS_TABS[s.tab].name
    };
    if cur_tab == tab {
        show_settings(sv, v);
    } else {
        pick_settings_tab(sv, v, settings_tab_index(tab));
    }
}

// ---------------------------------------------------------------- View methods (settings + link + theme + update)

impl View {
    /// Port of Go `(v *View) bodySize()` (settings_view.go).
    pub fn body_size(&self) -> (f64, f64) {
        let (w, mut h) = if let Some(s) = &self.s {
            s.viewport()
        } else {
            (1320.0, 860.0)
        };
        for n in [&self.header, &self.ui_bar, &self.rule].into_iter().flatten() {
            if n.parent().is_some() {
                if let Some(above) = n.prop_f64("height") {
                    h -= above;
                }
            }
        }
        (w, h)
    }

    /// Port of Go `(v *View) openSettings()` (settings_view.go).
    pub fn open_settings(&mut self) {
        if self.settings.is_some() {
            return;
        }
        let tab = settings_tab_index(&self.hub.settings().settings_tab);
        if !self.upd.busy {
            self.upd.inline = false;
        }
        let (bw, bh) = self.body_size();
        let (w, h) = settings_size(bw, bh);
        let dlg = dialog("Settings").card_size(w, h);
        let sv = Rc::new(RefCell::new(SettingsView {
            dialog: dlg.clone(),
            tab,
            w,
            h,
            slim: w < SET_SLIM_BELOW,
            cols: 1,
            pane: None,
            rows: Vec::new(),
            pane_box: panel(),
            scroll: None,
            side: vstack(),
            shape: String::new(),
            anim_gen: 0,
            anim_frames: Vec::new(),
            note: String::new(),
            note_err: false,
            note_tab: String::new(),
            sprite_out: String::new(),
            preview: String::new(),
            link: None,
            link_previewed: false,
            tests: HashMap::new(),
        }));
        layout_settings(&sv, self);
        self.show_dialog(dlg);
        self.settings.set_rc(sv.clone());
        let (at, _) = gallery_loaded_at();
        if gallery_stale(at, SystemTime::now()) {
            let pv = self.pinned();
            let sv_id = Rc::as_ptr(&sv) as usize;
            load_gallery(true, move || gallery_loaded_cb(pv, sv_id));
        }
    }

    /// Port of Go `(v *View) showLink(l installLink)` (link.go).
    pub fn show_install_link(&mut self, l: InstallLink) {
        let tab = match l.kind.as_str() {
            "theme" => "Appearance",
            "animation" => "Animations",
            _ => return,
        };
        if self.settings.is_none() {
            self.open_settings();
        }
        let Some(sv) = self.settings.get::<SettingsView>() else {
            return;
        };
        let cur_tab = {
            let mut s = sv.borrow_mut();
            s.link = Some(l);
            s.link_previewed = false;
            s.tab
        };
        let pv = self.pinned();
        let sv_id = Rc::as_ptr(&sv) as usize;
        load_gallery(true, move || gallery_loaded_cb(pv, sv_id));
        let want_idx = settings_tab_index(tab);
        if want_idx != cur_tab {
            pick_settings_tab(&sv, self, want_idx);
            return;
        }
        show_settings(&sv, self);
    }

    fn start_tour_if_available(&mut self) {
        self.start_tour();
    }
}

// ---------------------------------------------------------------- SettingsHooks implementation

/// Default implementation of `View`'s `SettingsHooks` wired to `settings_view.rs`.
pub struct DefaultSettingsHooks;

/// Installs `DefaultSettingsHooks` onto `View`.
pub fn install_settings_hooks(v: &mut View) {
    v.install_settings_hooks(Rc::new(DefaultSettingsHooks));
}

impl SettingsHooks for DefaultSettingsHooks {
    fn open_settings(&self, v: &mut View) {
        v.open_settings();
    }

    fn settings_refresh(&self, v: &mut View, set: &Settings) {
        if let Some(sv) = v.settings.get::<SettingsView>() {
            refresh_settings(&sv, v, set);
        }
    }

    fn settings_fit(&self, v: &mut View) {
        if let Some(sv) = v.settings.get::<SettingsView>() {
            fit_settings(&sv, v);
        }
    }

    fn settings_close(&self, v: &mut View) {
        if let Some(sv) = v.settings.get::<SettingsView>() {
            close_settings(&sv, v);
        }
    }

    fn open_palette(&self, v: &mut View) {
        v.open_palette();
    }

    fn open_shortcuts(&self, v: &mut View) {
        v.open_shortcuts();
    }

    fn confirm_resume(&self, v: &mut View, list: Vec<Arc<sb_core::Agent>>) {
        v.confirm_resume(&list);
    }

    fn show_link(&self, v: &mut View, link: InstallLink) {
        v.show_install_link(link);
    }
}

// ================================================================
// UI parts of usage.go: limit gauges, header chip, usage dialog
// ================================================================

/// Port of Go `setChanged(n, k, v)` for string props (usage.go).
pub fn set_changed_str(n: &Node, k: &str, v: &str) {
    if n.prop_str(k).as_deref() != Some(v) {
        n.set_prop(k, v);
    }
}

/// Port of Go `setChanged(n, k, v)` for f64 props (usage.go).
pub fn set_changed_f64(n: &Node, k: &str, v: f64) {
    if n.prop_f64(k) != Some(v) {
        n.set_prop(k, v);
    }
}

/// Port of Go `resetText(resets, now)` (usage.go).
pub fn reset_text(resets: GoTime, now: DateTime<Utc>) -> String {
    if resets.is_zero() {
        return String::new();
    }
    let at = DateTime::from_timestamp(resets.unix(), 0);
    format!("resets {}", ui_resets(at, now))
}

/// Port of Go `limitMeterW(label, used)` (usage.go).
pub fn limit_meter_w(lbl: &str, used: f64) -> f64 {
    text_w(lbl, 12.0, false)
        + 2.0 * LIMIT_LABEL_GAP
        + LIMIT_BAR_W
        + text_w(&limit_pct(used), 11.0, true)
}

/// Port of Go `newLimitGauge(label)` (usage.go).
pub fn new_limit_gauge(lbl: &str) -> LimitGauge {
    let bar = panel()
        .w(LIMIT_BAR_W)
        .h(5.0)
        .radius(2.5)
        .bg("$edgeSoft");
    let pct = label("").font_size(11.0).mono();
    let name = label(lbl).font_size(12.0).color("$inkFaint");
    let box_ = hstack()
        .gap(LIMIT_LABEL_GAP)
        .align(Align::Center)
        .kids([name.clone(), bar.clone(), pct.clone()]);
    LimitGauge {
        box_,
        name,
        bar,
        pct,
        tip: String::new(),
        color: String::new(),
    }
}

/// Port of Go `(g *limitGauge) show(window, used, resets, now)` (usage.go).
pub fn show_limit_gauge(
    g: &mut LimitGauge,
    window: &str,
    used: f64,
    resets: GoTime,
    now: DateTime<Utc>,
) {
    let rtxt = reset_text(resets, now);
    let (fill_frac, tip) = limit_bar(window, used, &rtxt);
    let color = limit_color(used);
    set_changed_str(&g.box_, "tip", &tip);
    set_changed_str(&g.bar, "tip", &tip);
    let w = LIMIT_BAR_W * fill_frac;
    let fill_node = g
        .bar
        .children()
        .into_iter()
        .next()
        .unwrap_or_else(|| {
            panel().h(5.0).radius(2.5).anchor(A {
                left: px(0.0),
                center_y: px(0.0),
                ..A::default()
            })
        });
    set_kid(&g.bar, &fill_node, w > 0.0);
    set_changed_f64(&fill_node, "width", ((w * 2.0).round() / 2.0).max(2.5));
    set_changed_str(&fill_node, "bg", color);
    set_changed_str(&g.pct, "text", &limit_pct(used));
    set_changed_str(&g.pct, "color", color);
    g.tip = tip;
    g.color = color.to_string();
}

/// Port of Go `limitMeter(label, window, used, resets)` (usage.go).
pub fn limit_meter(lbl: &str, window: &str, used: f64, resets: GoTime) -> Node {
    let mut g = new_limit_gauge(lbl);
    show_limit_gauge(&mut g, window, used, resets, Utc::now());
    g.box_
}

/// Port of Go `newLimitGroup()` (usage.go).
pub fn new_limit_group() -> LimitGroup {
    LimitGroup {
        name: label("").font_size(12.0).color("$inkFaint"),
        no_five: panel(),
        no_week: panel(),
        five: new_limit_gauge("5h"),
        week: new_limit_gauge("7d"),
        cells: Vec::new(),
    }
}

/// Port of Go `(g *limitGroup) show(key, l, now)` (usage.go).
pub fn show_limit_group(
    g: &mut LimitGroup,
    key: &str,
    l: &Limits,
    now: DateTime<Utc>,
) -> LimitSize {
    let lname = limit_name(key);
    set_changed_str(&g.name, "text", &lname);
    let mut size = LimitSize {
        name: text_w(&lname, 12.0, false),
        five: 0.0,
        week: 0.0,
    };
    g.cells = vec![g.name.clone(), g.no_five.clone(), g.no_week.clone()];
    if l.has_five {
        show_limit_gauge(&mut g.five, "5-hour", l.five, l.five_resets, now);
        g.cells[1] = g.five.box_.clone();
        size.five = limit_meter_w("5h", l.five);
    }
    if l.has_week {
        show_limit_gauge(&mut g.week, "Weekly", l.week, l.week_resets, now);
        g.cells[2] = g.week.box_.clone();
        size.week = limit_meter_w("7d", l.week);
    }
    size
}

impl View {
    /// Port of Go `(v *View) limitsChanged()` (usage.go).
    pub fn limits_changed(&mut self) {
        self.draw_limits();
    }

    /// Port of Go `(v *View) chipLabel()` (usage.go).
    pub fn chip_label(&self) -> (String, f64) {
        let (lbl, used) = worst_limit(&hub_limits(&self.hub));
        if !lbl.is_empty() {
            return (lbl, used);
        }
        ("Usage".to_string(), -1.0)
    }

    /// Port of Go `(v *View) measureChip()` (usage.go).
    pub fn measure_chip(&mut self) {
        let (lbl, used) = self.chip_label();
        self.chip_w = text_w(&lbl, 12.0, false) + 2.0 * CONTROL_PAD_X;
        if used >= 0.0 {
            self.chip_w += LIMIT_BAR_W + text_w(&limit_pct(used), 11.0, true) + 2.0 * LIMIT_LABEL_GAP;
        }
    }

    /// Port of Go `(v *View) drawChip()` (usage.go).
    pub fn draw_chip(&mut self) -> Node {
        let (lbl, used) = self.chip_label();
        let key = ChipKey {
            label: lbl.clone(),
            used,
            w: self.chip_w,
        };
        if let Some(chip) = &self.chip {
            if self.chip_key == key {
                return chip.clone();
            }
        }
        self.chip_key = key;
        let row = hstack()
            .gap(LIMIT_LABEL_GAP)
            .align(Align::Center)
            .anchor(A {
                left: px(CONTROL_PAD_X),
                center_y: px(0.0),
                ..A::default()
            })
            .kids([label(&lbl).font_size(12.0).color("$inkDim")]);
        let tip = "Usage limits";
        if used >= 0.0 {
            let (fill_frac, _) = limit_bar("", used, "");
            let bar = panel()
                .w(LIMIT_BAR_W)
                .h(5.0)
                .radius(2.5)
                .bg("$edgeSoft");
            let w = LIMIT_BAR_W * fill_frac;
            if w > 0.0 {
                bar.add(
                    panel()
                        .w(w.max(2.5))
                        .h(5.0)
                        .radius(2.5)
                        .bg(limit_color(used))
                        .anchor(A {
                            left: px(0.0),
                            center_y: px(0.0),
                            ..A::default()
                        }),
                );
            }
            row.add(bar);
            row.add(
                label(limit_pct(used))
                    .font_size(11.0)
                    .mono()
                    .color(limit_color(used)),
            );
        }
        let weak_v = self.weak();
        let chip = panel()
            .w(self.chip_w)
            .h(28.0)
            .radius(6.0)
            .bg("$panelAlt")
            .border("$edgeSoft", 1.0)
            .kids([
                row,
                glass()
                    .hover_fill("$hover")
                    .anchor(fill())
                    .tip(tip)
                    .on_pick(move |_, _, _| {
                        if let Some(vr) = weak_v.upgrade() {
                            vr.borrow_mut().open_usage();
                        }
                    }),
            ]);
        self.chip = Some(chip.clone());
        chip
    }

    /// Port of Go `(v *View) openUsage()` (usage.go).
    pub fn open_usage(&mut self) {
        let box_n = vstack().gap(12.0).align(Align::Stretch).anchor(A {
            left: px(20.0),
            right: px(20.0),
            top: px(16.0),
            ..A::default()
        });
        let mut h = 110.0;
        let all = hub_limits(&self.hub);
        let now = Utc::now();
        for p in limit_keys(all.keys()) {
            let Some(l) = all.get(&p) else { continue };
            if !l.has_five && !l.has_week {
                continue;
            }
            box_n.add(label(limit_name(&p)).font_size(12.0).weight(600).color("$ink"));
            h += 30.0;
            let meters = [
                (l.has_five, "5-hour", l.five, l.five_resets),
                (l.has_week, "Weekly", l.week, l.week_resets),
            ];
            for (has, window, used, resets) in meters {
                if !has {
                    continue;
                }
                box_n.add(hstack().gap(10.0).align(Align::Center).kids([
                    limit_meter(window, window, used, resets),
                    label(reset_text(resets, now))
                        .font_size(12.0)
                        .color("$inkFaint"),
                ]));
                h += 30.0;
            }
        }
        let dlg = dialog("Usage").card_size(380.0, h).kids([
            box_n,
            button("Done")
                .primary()
                .anchor(A {
                    right: px(20.0),
                    bottom: px(16.0),
                    ..A::default()
                })
                .on_click(self.cb(View::close_dialog)),
        ]);
        self.show_dialog(dlg);
    }

    /// Port of Go `(v *View) drawLimits()` (usage.go).
    pub fn draw_limits(&mut self) {
        let all = hub_limits(&self.hub);
        let now = Utc::now();
        let mut drawn: HashMap<String, LimitGroup> = HashMap::new();
        let mut groups: Vec<Vec<Node>> = Vec::new();
        let mut sizes: Vec<LimitSize> = Vec::new();
        for p in limit_keys(all.keys()) {
            let Some(l) = all.get(&p) else { continue };
            if !l.has_five && !l.has_week {
                continue;
            }
            let mut g = self
                .limit_drawn
                .remove(&p)
                .unwrap_or_else(new_limit_group);
            sizes.push(show_limit_group(&mut g, &p, l, now));
            groups.push(g.cells.clone());
            drawn.insert(p, g);
        }
        self.limit_drawn = drawn;

        let mut cols = Vec::new();
        for (i, col) in limit_columns(groups.len()).into_iter().enumerate() {
            if i == self.limit_col_nodes.len() {
                self.limit_col_nodes.push(
                    grid([GridCol::content(), GridCol::content(), GridCol::content()])
                        .col_gap(LIMIT_GROUP_GAP)
                        .row_gap(LIMIT_ROW_GAP),
                );
            }
            let mut kids = Vec::new();
            for j in col {
                kids.extend(groups[j].iter().cloned());
            }
            set_kids(&self.limit_col_nodes[i], &kids);
            cols.push(self.limit_col_nodes[i].clone());
        }
        let w = limits_width(&sizes);
        let moved = self.limit_cols != cols || w != self.limits_w;
        self.limit_cols = cols;
        self.limits_w = w;
        if self.header.is_none() || self.s.is_none() {
            return;
        }
        if let Some(s) = &self.s {
            let (vw, _) = s.viewport();
            if moved || self.header_layout(vw).fit().chip {
                self.fit_header();
            }
        }
    }
}

/// Port of Go `nodeTexts(n)` (settings_test.go): collects every text, label, title, and
/// select option string in a `caution::Node` subtree.
pub fn node_texts(n: &Node) -> Vec<String> {
    let mut out = Vec::new();
    for k in ["text", "label", "title"] {
        if let Some(s) = n.prop_str(k) {
            if !s.is_empty() {
                out.push(s);
            }
        }
    }
    if let Some(opts) = n.prop_strings("options") {
        out.extend(opts);
    }
    for c in n.children() {
        out.extend(node_texts(&c));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn test_view() -> crate::view::ViewRef {
        let hub = Hub::new(BTreeMap::new(), "");
        let vr = View::new(None, hub, false);
        vr.borrow_mut()
            .install_settings_hooks(Rc::new(DefaultSettingsHooks));
        vr.borrow_mut().body = Some(panel());
        vr
    }

    #[test]
    fn settings_size_clamps_between_min_and_max() {
        assert_eq!(settings_size(1400.0, 900.0), (SET_MAX_W, SET_MAX_H));
        assert_eq!(settings_size(600.0, 500.0), (520.0, 420.0));
        assert_eq!(settings_size(400.0, 300.0), (384.0, 284.0));
    }

    #[test]
    fn settings_opens_all_tabs_and_switches_cleanly() {
        let vr = test_view();
        vr.borrow_mut().open_settings();
        let sv = vr.borrow().settings.get::<SettingsView>().expect("settings open");
        assert_eq!(sv.borrow().tab, 0);
        let gen_texts = node_texts(&sv.borrow().pane_box);
        assert!(gen_texts.iter().any(|t| t == "General"));
        assert!(gen_texts.iter().any(|t| t == "Show the tour"));
        assert!(gen_texts.iter().any(|t| t == "Finished sessions"));

        for (i, tab) in SETTINGS_TABS.iter().enumerate() {
            pick_settings_tab(&sv, &mut vr.borrow_mut(), i);
            let texts = node_texts(&sv.borrow().pane_box);
            assert!(
                texts.iter().any(|t| t == tab.name),
                "tab {} missing heading in {:?}",
                tab.name,
                texts
            );
        }

        // Refresh syncs checked/selected state in-place without dropping pane.
        let mut set = vr.borrow().hub.settings();
        set.sounds = false;
        pick_settings_tab(&sv, &mut vr.borrow_mut(), 0);
        refresh_settings(&sv, &mut vr.borrow_mut(), &set);
        assert!(sv.borrow().pane.is_some());

        vr.borrow_mut().close_dialog();
        assert!(vr.borrow().settings.is_none());
    }

    #[test]
    fn import_file_handles_theme_animation_and_invalid_json() {
        let vr = test_view();
        vr.borrow_mut().open_settings();
        let sv = vr.borrow().settings.get::<SettingsView>().unwrap();

        // Invalid JSON (no colors or frames).
        import_file(&sv, &mut vr.borrow_mut(), br#"{"name":"bad"}"#);
        assert!(sv.borrow().note_err);
        assert!(sv.borrow().note.contains("not a theme or animation file"));

        // Valid theme JSON.
        let theme_json = br##"{"name":"Ocean","base":"Graphite","colors":{"accent":"#112233"}}"##;
        import_file(&sv, &mut vr.borrow_mut(), theme_json);
        assert!(!sv.borrow().note_err, "unexpected err: {}", sv.borrow().note);
        assert_eq!(sv.borrow().note, "Imported Ocean.");
        assert_eq!(vr.borrow().hub.settings().theme, "Ocean");

        // Valid animation JSON.
        let sprite_json = br##"{"name":"wave","still":0,"frames":[["#"]]}"##;
        import_file(&sv, &mut vr.borrow_mut(), sprite_json);
        assert!(!sv.borrow().note_err, "unexpected err: {}", sv.borrow().note);
        assert_eq!(sv.borrow().note, "Imported wave and turned it on.");
        assert!(vr.borrow().hub.settings().sprites.contains_key("wave"));

        assert_eq!(share_file_name("My/Theme:1"), "My-Theme-1.json");
    }

    #[test]
    fn usage_gauges_chip_and_dialog_reflect_limits() {
        let vr = test_view();
        {
            let hub = vr.borrow().hub.clone();
            let mut inner = hub.mu.lock();
            inner.limits.insert(
                "claude".into(),
                Limits {
                    five: 75.0,
                    week: 32.0,
                    has_five: true,
                    has_week: true,
                    five_resets: GoTime::from_unix(1795467600, 0),
                    ..Default::default()
                },
            );
            inner.limits.insert(
                "codex".into(),
                Limits {
                    five: 92.0,
                    has_five: true,
                    ..Default::default()
                },
            );
        }

        let (lbl, used) = vr.borrow().chip_label();
        assert_eq!(lbl, "Codex 5h");
        assert_eq!(used, 92.0);

        vr.borrow_mut().measure_chip();
        assert!(vr.borrow().chip_w > 0.0);
        let chip = vr.borrow_mut().draw_chip();
        let chip_texts = node_texts(&chip);
        assert!(chip_texts.iter().any(|t| t == "Codex 5h"));
        assert!(chip_texts.iter().any(|t| t == "92%"));

        vr.borrow_mut().draw_limits();
        assert_eq!(vr.borrow().limit_cols.len(), 2);
        assert!(vr.borrow().limits_w > 0.0);

        vr.borrow_mut().open_usage();
        let dlg = vr.borrow().dialog.clone().expect("usage dialog");
        let dlg_texts = node_texts(&dlg);
        assert!(dlg_texts.iter().any(|t| t == "Usage"));
        assert!(dlg_texts.iter().any(|t| t == "Claude"));
        assert!(dlg_texts.iter().any(|t| t == "Codex"));
        assert!(dlg_texts.iter().any(|t| t == "75%"));
        assert!(dlg_texts.iter().any(|t| t == "92%"));
        assert!(dlg_texts.iter().any(|t| t == "Done"));
    }

    #[test]
    fn limit_gauge_color_thresholds_and_bar_visibility() {
        let mut g = new_limit_gauge("5h");
        let now = Utc::now();
        show_limit_gauge(&mut g, "5-hour", 0.0, GoTime::zero(), now);
        assert!(g.bar.children().is_empty(), "0% should hide fill bar");
        assert_eq!(g.pct.prop_str("text").as_deref(), Some("0%"));
        assert_eq!(g.pct.prop_str("color").as_deref(), Some("$inkDim"));

        show_limit_gauge(&mut g, "5-hour", 75.0, GoTime::zero(), now);
        assert_eq!(g.bar.children().len(), 1);
        assert_eq!(g.pct.prop_str("color").as_deref(), Some("$stNeed"));

        show_limit_gauge(&mut g, "5-hour", 95.0, GoTime::zero(), now);
        assert_eq!(g.pct.prop_str("color").as_deref(), Some("$stFail"));
        assert_eq!(g.box_.prop_str("tip").as_deref(), Some("5-hour window 95% used"));
    }
}
