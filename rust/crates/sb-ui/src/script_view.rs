//! Port of script_view.go: Scripts settings tab, script key bindings, command palette items,
//! command argument prompt, banner/repo notices, repo script review, script changes/ask dialogs,
//! and interactive "Try a line of script" evaluator.

use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use caution::{
    button, checkbox, dialog, glass, hstack, label, panel, px, scroll, text_field, vstack, Align,
    Node, A,
};
use sb_core::{Agent, Pending, Settings};

use crate::hosts_view::PaletteItem;
use crate::icons::{IC_FAIL, IC_FOLDER, IC_KEYS, IC_LAYERS, IC_RETRY, IC_SPARKLES};
use crate::measure::{expand_tabs, icon, text_w};
use crate::settings_view::SettingsPane;
use crate::view::{clip, fill, value_of, View, MOD_LABEL, SHIFT_LABEL, WALL_PAD};

pub const REPO_SCRIPT_FILE: &str = ".switchboard.clj";
pub const TRY_LINE_HELP: &str = "Run one line against your sessions and see the result.";
pub const TRY_LINE_EXAMPLE: &str = "(count (sb/sessions))";

/// Port of Go `scriptItem` (scripts.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptItem {
    pub kind: String,
    pub name: String,
    pub label: String,
    pub where_: String,
    pub args: Vec<String>,
}

/// Port of Go `regInfo` (scripts.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegInfo {
    pub key: String,
    pub what: String,
    pub label: String,
    pub file: String,
    pub line: i32,
    pub runs: i32,
    pub off: bool,
    pub muted: bool,
    pub last_err: String,
}

/// Port of Go `repoInfo` (scripts_repo.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoInfo {
    pub key: String,
    pub label: String,
    pub phrase: String,
    pub hash: String,
    pub text: String,
    pub approved: bool,
    pub err: String,
}

/// Port of Go `scriptChange` (scripts.go).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptChange {
    pub name: String,
    pub old: String,
    pub new: String,
}

/// Port of Go `scriptStarter` (scripts_repo.go).
#[derive(Clone, Copy)]
pub struct ScriptStarter {
    pub name: &'static str,
    pub title: &'static str,
    pub what: &'static str,
    pub code: fn(&str) -> String,
}

pub fn starter_standup(name: &str) -> String {
    format!(
        r#"(sb/defcommand "{name}" {{:doc "Show sessions per goal"}}
  (fn []
    (let [lines (for [g (sb/goals)] (str (:name g) ": " (count (:sessions g)) " sessions"))]
      (sb/toast! (if (empty? lines) "No goals yet" (str/join "\n" lines))))))
"#
    )
}

pub fn starter_ctx(_name: &str) -> String {
    r#"(sb/badge :ctx
  (fn [s]
    (let [p (/ (:ctx-used s) (max 1 (:ctx-window s)))]
      (when (> p 0.8) {:text (str "ctx " (int (* 100 p)) "%") :tone :warn}))))
"#
    .to_string()
}

pub fn starter_quiet(_name: &str) -> String {
    r#"(def told (atom #{}))

(sb/every "1m"
  (fn []
    (doseq [s (sb/sessions {:state :working})]
      (if (> (:quiet-seconds s) 900)
        (when-not (@told (:id s))
          (swap! told conj (:id s))
          (sb/notify! "Quiet for 15 minutes" (:title s)))
        (swap! told disj (:id s))))))
"#
    .to_string()
}

pub fn hello_script(name: &str) -> String {
    format!(
        r#"(sb/defcommand "{name}" {{:doc "Say hello"}}
  (fn [] (sb/toast! "Hello")))
"#
    )
}

pub const SCRIPT_STARTERS: [ScriptStarter; 3] = [
    ScriptStarter {
        name: "standup",
        title: "/standup command",
        what: "Shows sessions per goal.",
        code: starter_standup,
    },
    ScriptStarter {
        name: "ctx",
        title: "ctx label on tiles",
        what: "Shows when a session's context is over 80%.",
        code: starter_ctx,
    },
    ScriptStarter {
        name: "quiet",
        title: "Quiet session alert",
        what: "Notifies you when a session is quiet for 15 minutes.",
        code: starter_quiet,
    },
];

/// UI-facing adapter for `sb-scripts` (which is owned by the Gemini hosts+scripting team).
/// Downcast from `hub.scripts().as_any()` once `sb-scripts` implements it, or mocked in tests.
#[allow(unused_variables)]
pub trait ScriptUiHost: Send + Sync {
    fn dir(&self) -> String {
        String::new()
    }
    fn menu(&self) -> Vec<ScriptItem> {
        Vec::new()
    }
    fn reg_infos(&self) -> Vec<RegInfo> {
        Vec::new()
    }
    fn file_count(&self) -> usize {
        0
    }
    fn repo_infos(&self) -> Vec<RepoInfo> {
        Vec::new()
    }
    fn notices(&self) -> Vec<RepoInfo> {
        Vec::new()
    }
    fn last_changes(&self) -> Vec<ScriptChange> {
        Vec::new()
    }
    fn set_muted(&self, key: &str, muted: bool) {}
    fn approve_repo(&self, key: &str, hash: &str) {}
    fn revoke_repo(&self, key: &str) {}
    fn run_gesture(&self, kind: &str, name: &str, args: &[String], target: Option<Arc<Agent>>) {}
    fn eval(&self, src: &str, target: Option<Arc<Agent>>) -> (String, bool) {
        ("scripts runtime is not installed".to_string(), false)
    }
    fn create_script(&self, base: &str, code: fn(&str) -> String) -> Result<String, String> {
        Err("scripts don't run in demo mode".to_string())
    }
}

/// Optional wrapper a caller/test can register as `hub.install_scripts(...)` to expose
/// full `ScriptUiHost` capabilities through `sb_core::traits::ScriptHost`.
pub struct ScriptUiBridge {
    pub ui: Arc<dyn ScriptUiHost>,
    pub banner_fn: Arc<dyn Fn() -> String + Send + Sync>,
    pub on_turn_on: Arc<dyn Fn() + Send + Sync>,
    pub on_set_problem: Arc<dyn Fn(&str) + Send + Sync>,
    pub on_ignore_repo: Arc<dyn Fn(&str, &str) + Send + Sync>,
}

impl sb_core::traits::ScriptHost for ScriptUiBridge {
    fn turn_on(&self) {
        (self.on_turn_on)();
    }
    fn set_problem(&self, text: &str) {
        (self.on_set_problem)(text);
    }
    fn banner(&self) -> String {
        (self.banner_fn)()
    }
    fn ignore_repo(&self, key: &str, hash: &str) {
        (self.on_ignore_repo)(key, hash);
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

struct ViewScriptView {
    pinned: Option<caution::Pinned<crate::view::ViewRef>>,
    native: bool,
}

impl sb_scripts::ScriptView for ViewScriptView {
    fn is_native(&self) -> bool {
        self.native
    }

    fn toast(&self, text: &str) {
        if let Some(p) = &self.pinned {
            let text = text.to_string();
            p.update(move |v| v.borrow_mut().toast(&text));
        }
    }

    fn target(&self) -> Option<Arc<Agent>> {
        let p = self.pinned.as_ref()?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        p.update(move |v| {
            let v = v.borrow();
            let t = v
                .hooks
                .focus
                .as_ref()
                .and_then(|h| h.focus_agent(&v))
                .or_else(|| v.sel.clone());
            let _ = tx.send(t);
        });
        rx.recv_timeout(std::time::Duration::from_millis(300)).ok().flatten()
    }

    fn view_info(&self) -> Option<sb_scripts::ViewInfo> {
        let p = self.pinned.as_ref()?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        p.update(move |v| {
            let v = v.borrow();
            let sel = v
                .sel
                .as_ref()
                .filter(|a| !Arc::ptr_eq(a, &v.hub.dispatcher))
                .map(|a| a.snapshot().meta.id)
                .unwrap_or_default();
            let open = v
                .hooks
                .focus
                .as_ref()
                .and_then(|h| h.focus_agent(&v))
                .filter(|a| !Arc::ptr_eq(a, &v.hub.dispatcher))
                .map(|a| a.snapshot().meta.id)
                .unwrap_or_default();
            let _ = tx.send(sb_scripts::ViewInfo {
                columns: v.cols as i64,
                goal: v.goal.clone(),
                project: v.project.clone(),
                host: v.host_only.clone(),
                selected: sel,
                open,
            });
        });
        rx.recv_timeout(std::time::Duration::from_millis(300)).ok()
    }

    fn ui_do(&self, act: sb_uiscript::Action) {
        if let Some(p) = &self.pinned {
            p.update(move |v| {
                let (actor, hub) = {
                    let vb = v.borrow();
                    (vb.ui_actor(), vb.hub.clone())
                };
                crate::ui_render::ui_do(&*actor, &hub, &act);
            });
        }
    }

    fn scripts_changed(&self) {
        if let Some(p) = &self.pinned {
            p.update(move |v| {
                let mut v = v.borrow_mut();
                v.bind_script_keys();
                v.draw_bar();
                if v.load_ui() {
                    v.apply_ui();
                } else {
                    v.refresh_ui();
                }
                let set = v.set.clone();
                if let Some(h) = v.hooks.settings.clone() {
                    h.settings_refresh(&mut v, &set);
                }
            });
        }
    }

    fn draw_bar(&self) {
        if let Some(p) = &self.pinned {
            p.update(move |v| v.borrow_mut().draw_bar());
        }
    }

    fn agent_changed(&self, a: &Arc<Agent>) {
        if let Some(p) = &self.pinned {
            let a = a.clone();
            let snap = a.snapshot();
            p.update(move |v| v.borrow_mut().on_agent_changed(&a, snap));
        }
    }
}

struct ScriptHostAdapter {
    host: sb_scripts::ScriptHost,
    view: Arc<ViewScriptView>,
}

impl ScriptUiHost for ScriptHostAdapter {
    fn dir(&self) -> String {
        self.host
            .dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    fn menu(&self) -> Vec<ScriptItem> {
        self.host
            .menu()
            .into_iter()
            .map(|it| ScriptItem {
                kind: it.kind,
                name: it.name,
                label: it.label,
                where_: it.where_,
                args: it.args,
            })
            .collect()
    }

    fn reg_infos(&self) -> Vec<RegInfo> {
        self.host
            .reg_infos()
            .into_iter()
            .map(|r| RegInfo {
                key: r.key,
                what: r.what,
                label: r.label,
                file: r.file,
                line: r.line as i32,
                runs: r.runs as i32,
                off: r.off,
                muted: r.muted,
                last_err: r.last_err,
            })
            .collect()
    }

    fn file_count(&self) -> usize {
        self.host.file_count()
    }

    fn repo_infos(&self) -> Vec<RepoInfo> {
        self.host
            .repo_infos()
            .into_iter()
            .map(|r| RepoInfo {
                key: r.key,
                label: r.label,
                phrase: r.phrase,
                hash: r.hash,
                text: r.text,
                approved: r.approved,
                err: r.err,
            })
            .collect()
    }

    fn notices(&self) -> Vec<RepoInfo> {
        self.host
            .notices()
            .into_iter()
            .map(|r| RepoInfo {
                key: r.key,
                label: r.label,
                phrase: r.phrase,
                hash: r.hash,
                text: r.text,
                approved: r.approved,
                err: r.err,
            })
            .collect()
    }

    fn last_changes(&self) -> Vec<ScriptChange> {
        self.host
            .last_changes()
            .into_iter()
            .map(|c| ScriptChange {
                name: c.name,
                old: c.old,
                new: c.new,
            })
            .collect()
    }

    fn set_muted(&self, key: &str, muted: bool) {
        self.host.set_muted(key, muted);
    }

    fn approve_repo(&self, key: &str, hash: &str) {
        self.host.approve_repo(key, hash);
    }

    fn revoke_repo(&self, key: &str) {
        self.host.revoke_repo(key);
    }

    fn run_gesture(&self, kind: &str, name: &str, args: &[String], target: Option<Arc<Agent>>) {
        self.host.run_gesture(
            self.view.clone(),
            kind,
            name,
            args.to_vec(),
            target,
        );
    }

    fn eval(&self, src: &str, target: Option<Arc<Agent>>) -> (String, bool) {
        self.host.eval(src, Some(self.view.clone()), target)
    }

    fn create_script(&self, base: &str, code: fn(&str) -> String) -> Result<String, String> {
        self.host
            .create_script(base, code)
            .map(|p| p.to_string_lossy().into_owned())
    }
}

fn script_ui(v: &View) -> Option<Arc<dyn ScriptUiHost>> {
    let sh = v.hub.scripts();
    if let Some(b) = sh.as_any().downcast_ref::<ScriptUiBridge>() {
        return Some(b.ui.clone());
    }
    if let Some(host) = sh.as_any().downcast_ref::<sb_scripts::ScriptHost>() {
        return Some(Arc::new(ScriptHostAdapter {
            host: host.clone(),
            view: Arc::new(ViewScriptView {
                pinned: v.pinned(),
                native: v.native,
            }),
        }));
    }
    None
}

/// Concrete `PanelHooks` implementation wiring `script_view`, `newbar`, and `changes_view::overlap`.
pub struct DefaultPanelHooks;

/// Installs `DefaultPanelHooks` onto `View`.
pub fn install_panel_hooks(v: &mut View) {
    v.install_panel_hooks(Rc::new(DefaultPanelHooks));
}

impl crate::view::PanelHooks for DefaultPanelHooks {
    fn show_script_ask(&self, v: &mut View, a: &Arc<Agent>, p: &Arc<Pending>, code: &str) {
        v.show_script_ask(a, p, code);
    }

    fn run_script_verb(&self, v: &mut View, text: &str) -> bool {
        v.run_script_verb(text)
    }

    fn bind_script_keys(&self, v: &mut View) {
        v.bind_script_keys();
    }

    fn overlay_script_slots(
        &self,
        _v: &mut View,
        m: &mut crate::ui_slots::UiMount,
        scripted: &[String],
    ) {
        for slot in scripted {
            m.slots
                .insert(slot.clone(), sb_scripts::script_slot_node(slot));
        }
    }

    fn draw_bar(&self, v: &mut View) {
        v.draw_bar();
    }

    fn run_command(&self, v: &mut View, name: &str) {
        if let Some(ui) = script_ui(v) {
            if let Some(it) = ui
                .menu()
                .into_iter()
                .find(|it| it.kind == "command" && it.name == name)
            {
                v.run_command_item(it, "");
                return;
            }
        }
        v.run_script("command", name, &[]);
    }

    fn unblur(&self, v: &mut View) {
        v.unblur();
    }

    fn badges_for(&self, v: &View, a: &Arc<Agent>) -> Vec<crate::view::TileFlag> {
        let sh = v.hub.scripts();
        let script_badges: Vec<crate::view::TileFlag> = sh
            .as_any()
            .downcast_ref::<sb_scripts::ScriptHost>()
            .map(|host| {
                host.badges_for(a)
                    .into_iter()
                    .map(|f| crate::view::TileFlag {
                        glyph: f.glyph,
                        color: f.color,
                        tip: f.tip,
                        text: f.text,
                    })
                    .collect()
            })
            .unwrap_or_default();
        let snap = a.snapshot();
        crate::changes_view::overlap::session_flags(&v.hub, a, &snap, false, &script_badges)
            .into_iter()
            .map(|f| crate::view::TileFlag {
                glyph: f.glyph,
                color: f.color,
                tip: f.tip,
                text: f.text,
            })
            .collect()
    }
}

/// Port of Go `keyTaken(combo)` (menubar.go / view.go): built-in Switchboard shortcuts.
pub fn key_taken(combo: &str) -> bool {
    let modk = sb_platform::MOD_KEY;
    let built_in = [
        format!("{modk}+k"),
        format!("{modk}+n"),
        format!("{modk}+,"),
        format!("{modk}+1"),
        format!("{modk}+2"),
        format!("{modk}+3"),
        format!("{modk}+4"),
        format!("{modk}+5"),
        format!("{modk}+6"),
        format!("{modk}+7"),
        format!("{modk}+f"),
        format!("{modk}+w"),
        format!("{modk}+["),
        format!("{modk}+]"),
        format!("{modk}+shift+n"),
        format!("{modk}+/"),
    ];
    built_in.iter().any(|k| k.eq_ignore_ascii_case(combo))
}

/// Port of Go `splitArgs(names, text)` (script_view.go).
pub fn split_args(names: &[String], text: &str) -> Vec<String> {
    let mut out = vec![String::new(); names.len()];
    let mut rest = text.trim();
    for i in 0..names.len() {
        if i == names.len() - 1 {
            out[i] = rest.to_string();
            break;
        }
        let (word, more) = rest.split_once(' ').unwrap_or((rest, ""));
        out[i] = word.to_string();
        rest = more.trim();
    }
    out
}

/// Port of Go `keyHint(combo)` (script_view.go).
pub fn key_hint(combo: &str) -> String {
    let mut b = String::new();
    for p in combo.split('+') {
        if p == sb_platform::MOD_KEY {
            b.push_str(MOD_LABEL);
        } else if p == "shift" {
            b.push_str(SHIFT_LABEL);
        } else if p.len() == 1 {
            b.push_str(&p.to_uppercase());
        } else {
            b.push_str(p);
        }
    }
    b
}

/// Port of Go `scriptNotice(text, reload)` (script_view.go).
pub fn script_notice(text: &str, reload: impl Fn() + 'static) -> Node {
    panel()
        .h(28.0)
        .bg("$panelAlt")
        .radius(6.0)
        .border("$stFail", 1.0)
        .tip(text)
        .no_fade()
        .kids([hstack()
            .gap(8.0)
            .align(Align::Center)
            .anchor(A {
                left: px(10.0),
                right: px(4.0),
                center_y: px(0.0),
                ..A::default()
            })
            .kids([
                icon(IC_FAIL, 12.0, "$stFail"),
                label(text)
                    .font_size(12.0)
                    .color("$inkDim")
                    .clips()
                    .fill(1.0),
                button("Reload scripts").on_click(reload),
            ])])
}

/// Port of Go `repoNotice(text, review, later)` (script_view.go).
pub fn repo_notice(
    text: &str,
    review: impl Fn() + 'static,
    later: impl Fn() + 'static,
) -> Node {
    panel()
        .h(28.0)
        .bg("$panelAlt")
        .radius(6.0)
        .border("$stNeed", 1.0)
        .tip(text)
        .no_fade()
        .kids([hstack()
            .gap(8.0)
            .align(Align::Center)
            .anchor(A {
                left: px(10.0),
                right: px(4.0),
                center_y: px(0.0),
                ..A::default()
            })
            .kids([
                icon(IC_FOLDER, 12.0, "$stNeed"),
                label(text)
                    .font_size(12.0)
                    .color("$inkDim")
                    .clips()
                    .fill(1.0),
                button("Not now").on_click(later),
                button("Review").primary().on_click(review),
            ])])
}

/// Port of Go `rewrittenMark(v, orig)` (script_view.go).
pub fn rewritten_mark(v: &View, orig: &str) -> Node {
    let lbl = "Changed by your script. Show the original";
    let orig_s = orig.to_string();
    let weak_v = v.weak();
    panel().h(18.0).w(text_w(lbl, 11.0, false) + 4.0).kids([
        label(lbl)
            .font_size(11.0)
            .color("$inkFaint")
            .anchor(A {
                left: px(0.0),
                center_y: px(0.0),
                ..A::default()
            }),
        glass()
            .hover_fill("$hover")
            .anchor(fill())
            .tip(clip(orig, 300))
            .on_pick(move |_, _, _| {
                if let Some(vr) = weak_v.upgrade() {
                    vr.borrow_mut()
                        .show_text("The message before your script changed it", &orig_s);
                }
            }),
    ])
}

/// Port of Go `codeBlock(text)` (script_view.go).
pub fn code_block(text: &str) -> Node {
    let box_n = vstack().gap(2.0).align(Align::Stretch).anchor(A {
        left: px(0.0),
        right: px(0.0),
        top: px(0.0),
        ..A::default()
    });
    let expanded = expand_tabs(text);
    for line in expanded.trim_end_matches('\n').split('\n') {
        let shown = if line.is_empty() { " " } else { line };
        box_n.add(
            label(shown)
                .font_size(12.0)
                .mono()
                .color("$ink")
                .wrap()
                .selectable(),
        );
    }
    box_n
}

/// Port of Go `tryLine` (script_view.go).
pub struct TryLine {
    pub field: Node,
    pub run: Node,
    pub out: Node,
}

/// Port of Go `scriptsShape(v, set)` (script_view.go).
pub fn scripts_shape(v: &View, set: &Settings) -> String {
    let mut b = String::new();
    b.push_str(&v.hub.scripts().banner());
    if let Some(ui) = script_ui(v) {
        for it in ui.menu() {
            b.push_str(&format!("{}{}{};", it.kind, it.name, it.where_));
        }
        for r in ui.repo_infos() {
            b.push_str(&format!("{}{}{}{};", r.key, r.hash, r.approved, r.err));
        }
    }
    b.push_str(&set.scripts_muted.join(","));
    b
}

// ---------------------------------------------------------------- SettingsPane::scripts

impl SettingsPane {
    /// Port of Go `(p *settingsPane) scripts()` (script_view.go).
    pub fn scripts(&mut self, v: &View) {
        let ui = script_ui(v);
        let dir = ui.as_ref().map(|u| u.dir()).unwrap_or_default();
        if ui.is_none() || dir.is_empty() {
            self.section("Scripts", "Scripts don't run in demo mode.");
            return;
        }
        let ui = ui.unwrap();
        let sh = v.hub.scripts();
        self.section(
            "Your scripts",
            "Add your own shortcuts, commands and automations.",
        );
        self.row(
            "Add a script",
            "Ask the dispatcher to write one, or start a new file.",
            hstack().gap(6.0).kids([
                button("Ask the dispatcher")
                    .primary()
                    .on_click(v.cb(View::ask_for_script)),
                button("New file").on_click(v.cb(View::new_script_file)),
            ]),
        );

        let infos = ui.reg_infos();
        let empty = ui.file_count() == 0;
        if empty {
            self.section("Starters", "");
            for st in SCRIPT_STARTERS {
                let weak_v = v.weak();
                self.row(
                    st.title,
                    st.what,
                    button("Add").on_click(move || {
                        if let Some(vr) = weak_v.upgrade() {
                            vr.borrow_mut().add_starter(st);
                        }
                    }),
                );
            }
        }

        let banner = sh.banner();
        let status = if !banner.is_empty() {
            banner.clone()
        } else if infos.is_empty() {
            "Your scripts don't add anything yet.".to_string()
        } else {
            "Running. Changes apply when you save.".to_string()
        };
        if !empty || !banner.is_empty() {
            let dir_open = dir.clone();
            let sh_reload = sh.clone();
            self.row(
                "Status",
                &status,
                hstack().gap(6.0).kids([
                    button("Open scripts folder").on_click(move || {
                        let d = dir_open.clone();
                        std::thread::spawn(move || {
                            let _ = sb_platform::open_file(&d);
                        });
                    }),
                    button("Reload").on_click(move || sh_reload.turn_on()),
                ]),
            );
        }
        if !ui.last_changes().is_empty() {
            self.row(
                "Edited outside Switchboard",
                "Check that you expected this change.",
                button("Show change").on_click(v.cb(View::show_script_changes)),
            );
        }
        if !infos.is_empty() {
            self.section(
                "What your scripts add",
                "Untick one to pause it. Anything that fails three times in a row pauses until you reload.",
            );
        }
        for r in infos {
            let mut desc = Vec::new();
            if !r.label.is_empty() {
                desc.push(format!("{}.", r.label.trim_end_matches('.')));
            }
            let ran = match r.runs {
                0 => "Hasn't run yet.".to_string(),
                1 => "Ran once.".to_string(),
                n => format!("Ran {n} times."),
            };
            desc.push(format!("{}, line {}. {ran}", r.file, r.line));
            if r.off && !r.muted {
                desc.push("Paused after three failures.".to_string());
            }
            if !r.last_err.is_empty() {
                desc.push(format!("Last error: {}", r.last_err));
            }
            let ui_m = ui.clone();
            let key = r.key.clone();
            let cb = checkbox("", !r.muted).on_toggle(move |on| ui_m.set_muted(&key, !on));
            self.row(&r.what, &desc.join(" "), cb);
        }

        let repos = ui.repo_infos();
        self.section(
            "Repository scripts",
            &format!(
                "A repository can include a {REPO_SCRIPT_FILE} script. It only runs after you allow it."
            ),
        );
        if repos.is_empty() {
            self.row("None yet", "", panel());
        }
        for r in repos {
            let (state, btn_lbl) = if !r.err.is_empty() {
                (format!("Couldn't load. {}", r.err), "Review")
            } else if r.approved {
                ("Allowed.".to_string(), "View")
            } else {
                ("Not allowed yet.".to_string(), "Review")
            };
            let weak_v = v.weak();
            let r_c = r.clone();
            self.row(
                &r.label,
                &state,
                button(btn_lbl).on_click(move || {
                    if let Some(vr) = weak_v.upgrade() {
                        vr.borrow_mut().review_repo(r_c.clone());
                    }
                }),
            );
        }

        self.section("Try a line of script", TRY_LINE_HELP);
        let t = v.new_try_line();
        self.body.add(panel().h(1.0).bg("$edgeSoft"));
        self.body
            .add(vstack().pad(12.0).gap(8.0).align(Align::Stretch).kids([
                hstack()
                    .gap(8.0)
                    .align(Align::Center)
                    .kids([t.field.fill(1.0), t.run]),
                t.out,
            ]));
    }
}

// ---------------------------------------------------------------- View script methods

impl View {
    fn script_target(&self) -> Option<Arc<Agent>> {
        if let Some(h) = &self.hooks.focus {
            if let Some(a) = h.focus_agent(self) {
                return Some(a);
            }
        }
        self.sel.clone()
    }

    /// Port of Go `(v *View) bindScriptKeys()` (script_view.go).
    pub fn bind_script_keys(&mut self) {
        let Some(sess) = self.s.clone() else { return };
        for off in self.script_keys.drain(..) {
            off.remove();
        }
        let Some(ui) = script_ui(self) else { return };
        let mut taken = Vec::new();
        for it in ui.menu() {
            if it.kind != "key" {
                continue;
            }
            let combo = it.name;
            if key_taken(&combo) {
                taken.push(key_hint(&combo));
                continue;
            }
            let combo_c = combo.clone();
            let weak_v = self.weak();
            self.script_keys.push(sess.on_key(&combo, move || {
                if let Some(vr) = weak_v.upgrade() {
                    let mut v = vr.borrow_mut();
                    if v.tour.is_none() {
                        v.run_script("key", &combo_c, &[]);
                    }
                }
            }));
        }
        if !taken.is_empty() {
            let sh = self.hub.scripts();
            let msg = format!(
                "{} is already a Switchboard shortcut. Pick another key.",
                taken.join(" and ")
            );
            std::thread::spawn(move || sh.set_problem(&msg));
        }
    }

    /// Port of Go `(v *View) runScript(kind, name, args...)` (script_view.go).
    pub fn run_script(&mut self, kind: &str, name: &str, args: &[String]) {
        if let Some(ui) = script_ui(self) {
            ui.run_gesture(kind, name, args, self.script_target());
        }
    }

    /// Port of Go `(v *View) runCommandItem(it, text)` (script_view.go).
    pub fn run_command_item(&mut self, it: ScriptItem, text: &str) {
        if it.args.is_empty() {
            let t = text.trim();
            if !t.is_empty() {
                self.run_script("command", &it.name, &[t.to_string()]);
            } else {
                self.run_script("command", &it.name, &[]);
            }
            return;
        }
        let vals = split_args(&it.args, text);
        if !vals.iter().any(|s| s.is_empty()) {
            self.run_script("command", &it.name, &vals);
            return;
        }
        self.ask_command_args(it, vals);
    }

    /// Port of Go `(v *View) askCommandArgs(it, vals)` (script_view.go).
    pub fn ask_command_args(&mut self, it: ScriptItem, vals: Vec<String>) {
        let mut fields = Vec::with_capacity(it.args.len());
        let box_n = vstack().gap(10.0).align(Align::Stretch).anchor(A {
            left: px(20.0),
            right: px(20.0),
            top: px(12.0),
            ..A::default()
        });
        for (i, name) in it.args.iter().enumerate() {
            let init = vals.get(i).map(String::as_str).unwrap_or("");
            let f = text_field(init).placeholder(name.as_str());
            fields.push(f.clone());
            box_n.add(label(name.as_str()).font_size(12.0).color("$inkDim"));
            box_n.add(f);
        }
        let run: Rc<dyn Fn()> = {
            let fields = fields.clone();
            let cmd_name = it.name.clone();
            let weak_v = self.weak();
            Rc::new(move || {
                let got: Vec<String> = fields
                    .iter()
                    .map(|f| value_of(f).trim().to_string())
                    .collect();
                if let Some(vr) = weak_v.upgrade() {
                    let mut v = vr.borrow_mut();
                    v.close_dialog();
                    v.run_script("command", &cmd_name, &got);
                }
            })
        };
        for f in &fields {
            let r = run.clone();
            f.on_submit(move |_| r());
        }
        let title = if it.label.is_empty() {
            format!("/{}", it.name)
        } else {
            it.label.clone()
        };
        let run_btn = run.clone();
        let dlg = dialog(title)
            .card_size(520.0, 120.0 + it.args.len() as f64 * 64.0)
            .kids([
                box_n,
                hstack()
                    .gap(8.0)
                    .anchor(A {
                        right: px(20.0),
                        bottom: px(18.0),
                        ..A::default()
                    })
                    .kids([
                        button("Cancel").on_click(self.cb(View::close_dialog)),
                        button("Run").primary().on_click(move || run_btn()),
                    ]),
            ]);
        self.show_dialog(dlg);
        if let Some(idx) = vals.iter().position(|s| s.is_empty()) {
            if let Some(f) = fields.get(idx) {
                f.focus();
            }
        }
    }

    /// Port of Go `(v *View) runScriptVerb(text)` (script_view.go).
    pub fn run_script_verb(&mut self, text: &str) -> bool {
        let t = text.trim();
        let Some(after) = t.strip_prefix('/') else {
            return false;
        };
        let (word, rest) = after.split_once(' ').unwrap_or((after, ""));
        let Some(ui) = script_ui(self) else {
            return false;
        };
        for it in ui.menu() {
            if it.kind == "command" && it.name == word {
                self.run_command_item(it, rest);
                return true;
            }
        }
        false
    }

    /// Port of Go `(v *View) scriptPaletteItems()` (script_view.go).
    pub fn script_palette_items(&self) -> Vec<PaletteItem> {
        let Some(ui) = script_ui(self) else {
            return Vec::new();
        };
        if ui.dir().is_empty() {
            return Vec::new();
        }
        let mut items = Vec::new();
        for it in ui.menu() {
            match it.kind.as_str() {
                "command" => {
                    let lbl = if it.label.is_empty() {
                        format!("/{}", it.name)
                    } else {
                        it.label.clone()
                    };
                    let key = format!("/{}", it.name);
                    let it_c = it.clone();
                    items.push(PaletteItem {
                        label: lbl,
                        key,
                        glyph: IC_SPARKLES,
                        run: Rc::new(move |v| v.run_command_item(it_c.clone(), "")),
                        group: "Scripts".into(),
                    });
                }
                "key" => {
                    let name = it.name.clone();
                    items.push(PaletteItem {
                        label: it.label.clone(),
                        key: key_hint(&it.name),
                        glyph: IC_KEYS,
                        run: Rc::new(move |v| v.run_script("key", &name, &[])),
                        group: "Scripts".into(),
                    });
                }
                _ => {}
            }
        }
        let sh = self.hub.scripts();
        items.push(PaletteItem {
            label: "Reload scripts".into(),
            key: String::new(),
            glyph: IC_RETRY,
            run: Rc::new(move |_| sh.turn_on()),
            group: "Scripts".into(),
        });
        items.push(PaletteItem {
            label: "Try a line of script".into(),
            key: String::new(),
            glyph: IC_SPARKLES,
            run: Rc::new(|v| v.open_try_line()),
            group: "Scripts".into(),
        });
        for r in ui.repo_infos() {
            let lbl = format!("Review the script in {}", r.label);
            let r_c = r.clone();
            items.push(PaletteItem {
                label: lbl,
                key: String::new(),
                glyph: IC_FOLDER,
                run: Rc::new(move |v| v.review_repo(r_c.clone())),
                group: "Scripts".into(),
            });
        }
        if !ui.last_changes().is_empty() {
            items.push(PaletteItem {
                label: "Show script changes".into(),
                key: String::new(),
                glyph: IC_LAYERS,
                run: Rc::new(|v| v.show_script_changes()),
                group: "Scripts".into(),
            });
        }
        items
    }

    /// Port of Go `(v *View) drawBar()` (script_view.go).
    pub fn draw_bar(&mut self) {
        let Some(ui_bar) = self.ui_bar.clone() else {
            return;
        };
        let mut notes: Vec<Node> = Vec::new();
        if let Some(n) = &self.ui_note {
            notes.push(n.clone());
        }
        let sh = self.hub.scripts();
        let banner = sh.banner();
        if !banner.is_empty() {
            let sh_r = sh.clone();
            notes.push(script_notice(&banner, move || sh_r.turn_on()));
        }
        if let Some(ui) = script_ui(self) {
            let pend = ui.notices();
            if let Some(r) = pend.first().cloned() {
                let mut text = if !r.err.is_empty() {
                    format!("The script in {} couldn't load. {}", r.phrase, r.err)
                } else {
                    let cap = if r.phrase.len() > 1 {
                        format!("T{}", &r.phrase[1..])
                    } else {
                        r.phrase.clone()
                    };
                    format!("{cap} has a script. It won't run until you allow it.")
                };
                if pend.len() > 1 {
                    text.push_str(&format!(" {} more repositories have one.", pend.len() - 1));
                }
                let weak_v = self.weak();
                let r_rev = r.clone();
                let sh_ign = sh.clone();
                let k_ign = r.key.clone();
                let h_ign = r.hash.clone();
                notes.push(repo_notice(
                    &text,
                    move || {
                        if let Some(vr) = weak_v.upgrade() {
                            vr.borrow_mut().review_repo(r_rev.clone());
                        }
                    },
                    move || sh_ign.ignore_repo(&k_ign, &h_ign),
                ));
            }
        }
        ui_bar.clear();
        if notes.is_empty() {
            ui_bar.h(0.0);
            return;
        }
        let h = notes.len() as f64 * 34.0 + 6.0;
        ui_bar.h(h).kids([vstack()
            .gap(6.0)
            .align(Align::Stretch)
            .anchor(A {
                left: px(WALL_PAD),
                right: px(WALL_PAD),
                center_y: px(0.0),
                ..A::default()
            })
            .kids(notes)]);
    }

    /// Port of Go `(v *View) backFromDialog()` (script_view.go).
    pub fn back_from_dialog(&self) -> (Rc<dyn Fn(&mut View)>, &'static str) {
        if self.settings.is_some() {
            (Rc::new(View::open_settings), "Back to Settings")
        } else {
            (Rc::new(View::close_dialog), "Close")
        }
    }

    /// Port of Go `(v *View) showOwnDialog(d, back)` (script_view.go).
    pub fn show_own_dialog(&mut self, d: Node, back: Rc<dyn Fn(&mut View)>) {
        self.show_dialog(d.clone());
        let weak_v = self.weak();
        d.on_dismiss(move || {
            if let Some(vr) = weak_v.upgrade() {
                back(&mut vr.borrow_mut());
            }
        });
    }

    /// Port of Go `(v *View) showScriptChanges()` (script_view.go).
    pub fn show_script_changes(&mut self) {
        let (back, back_label) = self.back_from_dialog();
        let list = vstack().gap(12.0).align(Align::Stretch).anchor(A {
            left: px(0.0),
            right: px(0.0),
            top: px(0.0),
            ..A::default()
        });
        list.add(
            label("These edits came from outside Switchboard. If you didn't make them, undo them in the file.")
                .font_size(12.0)
                .color("$inkDim")
                .wrap(),
        );
        if let Some(ui) = script_ui(self) {
            for c in ui.last_changes() {
                list.add(label(&c.name).font_size(13.0).weight(600).color("$ink"));
                list.add(
                    panel()
                        .bg("$codeBg")
                        .radius(6.0)
                        .pad(8.0)
                        .kids([code_block(&c.new)]),
                );
            }
        }
        let weak_v = self.weak();
        let back_btn = back.clone();
        let dlg = dialog("Script changes").card_size(760.0, 560.0).kids([
            scroll()
                .anchor(A {
                    left: px(20.0),
                    right: px(20.0),
                    top: px(12.0),
                    bottom: px(64.0),
                    ..A::default()
                })
                .kids([list]),
            hstack()
                .gap(8.0)
                .anchor(A {
                    right: px(20.0),
                    bottom: px(18.0),
                    ..A::default()
                })
                .kids([button(back_label).primary().on_click(move || {
                    if let Some(vr) = weak_v.upgrade() {
                        back_btn(&mut vr.borrow_mut());
                    }
                })]),
        ]);
        self.show_own_dialog(dlg, back);
    }

    /// Port of Go `(v *View) showScriptAsk(d, p, code)` (script_view.go).
    pub fn show_script_ask(&mut self, d: &Arc<Agent>, p: &Arc<Pending>, code: &str) {
        let req_id = p.req_id.clone();
        let d_deny = d.clone();
        let req_deny = req_id.clone();
        let weak_deny = self.weak();
        let d_allow = d.clone();
        let req_allow = req_id;
        let weak_allow = self.weak();
        let dlg = dialog("The dispatcher wants to save a script")
            .card_size(760.0, 560.0)
            .kids([
                vstack()
                    .gap(10.0)
                    .align(Align::Stretch)
                    .anchor(A {
                        left: px(20.0),
                        right: px(20.0),
                        top: px(12.0),
                        bottom: px(64.0),
                        ..A::default()
                    })
                    .kids([
                        label(&p.summary).font_size(13.0).color("$inkDim").wrap(),
                        scroll().fill(1.0).kids([code_block(code)]),
                    ]),
                hstack()
                    .gap(8.0)
                    .anchor(A {
                        right: px(20.0),
                        bottom: px(18.0),
                        ..A::default()
                    })
                    .kids([
                        button("Not now").on_click(self.cb(View::close_dialog)),
                        button("Deny").on_click(move || {
                            if let Some(vr) = weak_deny.upgrade() {
                                vr.borrow_mut().close_dialog();
                            }
                            crate::menubar::answer_agent(
                                &d_deny,
                                &req_deny,
                                false,
                                false,
                                &std::collections::BTreeMap::new(),
                            );
                        }),
                        button("Allow").primary().on_click(move || {
                            if let Some(vr) = weak_allow.upgrade() {
                                vr.borrow_mut().close_dialog();
                            }
                            crate::menubar::answer_agent(
                                &d_allow,
                                &req_allow,
                                true,
                                false,
                                &std::collections::BTreeMap::new(),
                            );
                        }),
                    ]),
            ]);
        self.show_dialog(dlg);
    }

    /// Port of Go `(v *View) showText(title, text)` (script_view.go).
    pub fn show_text(&mut self, title: &str, text: &str) {
        let dlg = dialog(title).card_size(640.0, 420.0).kids([
            scroll()
                .anchor(A {
                    left: px(20.0),
                    right: px(20.0),
                    top: px(12.0),
                    bottom: px(64.0),
                    ..A::default()
                })
                .kids([label(text)
                    .font_size(13.0)
                    .color("$ink")
                    .wrap()
                    .selectable()
                    .anchor(A {
                        left: px(0.0),
                        right: px(0.0),
                        top: px(0.0),
                        ..A::default()
                    })]),
            hstack()
                .gap(8.0)
                .anchor(A {
                    right: px(20.0),
                    bottom: px(18.0),
                    ..A::default()
                })
                .kids([button("Close").primary().on_click(self.cb(View::close_dialog))]),
        ]);
        self.show_dialog(dlg);
    }

    /// Port of Go `(v *View) reviewRepo(r)` (script_view.go).
    pub fn review_repo(&mut self, r: RepoInfo) {
        let ui = script_ui(self);
        let (back, back_label) = self.back_from_dialog();
        let note = if !r.err.is_empty() {
            format!("It couldn't load. {}", r.err)
        } else if r.approved {
            "It's allowed and running. If the file changes, you'll be asked again.".to_string()
        } else {
            "It only runs if you allow it, and only for sessions in this repository. If the file changes, you'll be asked again.".to_string()
        };
        let weak_b = self.weak();
        let back_b = back.clone();
        let mut buttons = vec![button(back_label).on_click(move || {
            if let Some(vr) = weak_b.upgrade() {
                back_b(&mut vr.borrow_mut());
            }
        })];
        let weak_act = self.weak();
        let back_act = back.clone();
        let key = r.key.clone();
        let hash = r.hash.clone();
        if r.approved {
            buttons.push(button("Turn off").on_click(move || {
                if let Some(u) = &ui {
                    u.revoke_repo(&key);
                }
                if let Some(vr) = weak_act.upgrade() {
                    back_act(&mut vr.borrow_mut());
                }
            }));
        } else {
            buttons.push(button("Allow").primary().on_click(move || {
                if let Some(u) = &ui {
                    u.approve_repo(&key, &hash);
                }
                if let Some(vr) = weak_act.upgrade() {
                    back_act(&mut vr.borrow_mut());
                }
            }));
        }
        let dlg = dialog(format!("Script in {}", r.label))
            .card_size(760.0, 560.0)
            .kids([
                vstack()
                    .gap(10.0)
                    .align(Align::Stretch)
                    .anchor(A {
                        left: px(20.0),
                        right: px(20.0),
                        top: px(12.0),
                        bottom: px(64.0),
                        ..A::default()
                    })
                    .kids([
                        label(note).font_size(12.0).color("$inkDim").wrap(),
                        scroll().fill(1.0).kids([code_block(&r.text)]),
                    ]),
                hstack()
                    .gap(8.0)
                    .anchor(A {
                        right: px(20.0),
                        bottom: px(18.0),
                        ..A::default()
                    })
                    .kids(buttons),
            ]);
        self.show_own_dialog(dlg, back);
    }

    /// Port of Go `(v *View) newTryLine()` (script_view.go).
    pub fn new_try_line(&self) -> TryLine {
        let field = text_field("").placeholder(TRY_LINE_EXAMPLE);
        let out = label("")
            .font_size(12.0)
            .mono()
            .color("$inkDim")
            .wrap()
            .selectable();
        let target = self.script_target();
        let run: Rc<dyn Fn()> = {
            let field = field.clone();
            let out = out.clone();
            let ui = script_ui(self);
            let sess = self.s.clone();
            Rc::new(move || {
                let mut src = value_of(&field).trim().to_string();
                if src.is_empty() {
                    src = TRY_LINE_EXAMPLE.to_string();
                    field.set_value(&src);
                }
                out.set_text("Running…").set_color("$inkDim");
                let Some(ui) = ui.clone() else {
                    out.set_text("scripts runtime is not installed")
                        .set_color("$stFail");
                    return;
                };
                let target = target.clone();
                if let Some(sess) = &sess {
                    let pinned_out = sess.pin(out.clone());
                    std::thread::spawn(move || {
                        let (res, ok) = ui.eval(&src, target);
                        pinned_out.update(move |o| {
                            o.set_text(res)
                                .set_color(if ok { "$ink" } else { "$stFail" });
                        });
                    });
                } else {
                    let (res, ok) = ui.eval(&src, target);
                    out.set_text(res)
                        .set_color(if ok { "$ink" } else { "$stFail" });
                }
            })
        };
        let run_sub = run.clone();
        field.on_submit(move |_| run_sub());
        let run_btn = button("Run").primary().on_click(move || run());
        TryLine {
            field,
            run: run_btn,
            out,
        }
    }

    /// Port of Go `(v *View) openTryLine()` (script_view.go).
    pub fn open_try_line(&mut self) {
        let (back, back_label) = self.back_from_dialog();
        let t = self.new_try_line();
        let field_focus = t.field.clone();
        let weak_v = self.weak();
        let back_btn = back.clone();
        let dlg = dialog("Try a line of script").card_size(640.0, 340.0).kids([
            vstack()
                .gap(10.0)
                .align(Align::Stretch)
                .anchor(A {
                    left: px(20.0),
                    right: px(20.0),
                    top: px(12.0),
                    bottom: px(64.0),
                    ..A::default()
                })
                .kids([
                    label(TRY_LINE_HELP).font_size(12.0).color("$inkDim").wrap(),
                    hstack()
                        .gap(8.0)
                        .align(Align::Center)
                        .kids([t.field.fill(1.0), t.run]),
                    scroll().fill(1.0).kids([t.out.anchor(A {
                        left: px(0.0),
                        right: px(0.0),
                        top: px(0.0),
                        ..A::default()
                    })]),
                ]),
            hstack()
                .gap(8.0)
                .anchor(A {
                    right: px(20.0),
                    bottom: px(18.0),
                    ..A::default()
                })
                .kids([button(back_label).on_click(move || {
                    if let Some(vr) = weak_v.upgrade() {
                        back_btn(&mut vr.borrow_mut());
                    }
                })]),
        ]);
        self.show_own_dialog(dlg, back);
        field_focus.focus();
    }

    /// Port of Go `(v *View) askForScript()` (script_view.go).
    pub fn ask_for_script(&mut self) {
        self.close_dialog();
        if let Some(h) = self.hooks.focus.clone() {
            h.close_focus(self);
        }
        if let Some(cmd) = &self.cmd {
            cmd.focus();
            cmd.set_value_now("Write a script that ");
        }
        self.keep_bar_draft();
    }

    /// Port of Go `(v *View) newScriptFile()` (script_view.go).
    pub fn new_script_file(&mut self) {
        let Some(ui) = script_ui(self) else { return };
        let pv = self.pinned();
        std::thread::spawn(move || {
            let (path, mut err) = match ui.create_script("hello", hello_script) {
                Ok(p) => (p, None),
                Err(e) => (String::new(), Some(e)),
            };
            if !path.is_empty() && sb_platform::open_file(&path).is_err() {
                if let Some(dir) = Path::new(&path).parent() {
                    let _ = sb_platform::open_file(&dir.to_string_lossy());
                }
                if err.is_none() {
                    err = Some(
                        "No app opens .clj files, so the scripts folder is open instead."
                            .to_string(),
                    );
                }
            }
            if let (Some(text), Some(pv)) = (err, pv) {
                pv.update(move |vr| vr.borrow_mut().toast(&text));
            }
        });
    }

    /// Port of Go `(v *View) addStarter(st)` (script_view.go).
    pub fn add_starter(&mut self, st: ScriptStarter) {
        let Some(ui) = script_ui(self) else { return };
        let pv = self.pinned();
        std::thread::spawn(move || {
            if let Err(text) = ui.create_script(st.name, st.code) {
                if let Some(pv) = pv {
                    pv.update(move |vr| vr.borrow_mut().toast(&text));
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use sb_core::Hub;

    use crate::settings_view::{node_texts, update_settings, DefaultSettingsHooks, SettingsView};

    struct MockScriptHost {
        dir: String,
        menu: Vec<ScriptItem>,
        regs: Vec<RegInfo>,
        repos: Vec<RepoInfo>,
        notices: Vec<RepoInfo>,
        changes: Vec<ScriptChange>,
        ran: Mutex<Vec<(String, String, Vec<String>)>>,
    }

    impl ScriptUiHost for MockScriptHost {
        fn dir(&self) -> String {
            self.dir.clone()
        }
        fn menu(&self) -> Vec<ScriptItem> {
            self.menu.clone()
        }
        fn reg_infos(&self) -> Vec<RegInfo> {
            self.regs.clone()
        }
        fn file_count(&self) -> usize {
            self.regs.len()
        }
        fn repo_infos(&self) -> Vec<RepoInfo> {
            self.repos.clone()
        }
        fn notices(&self) -> Vec<RepoInfo> {
            self.notices.clone()
        }
        fn last_changes(&self) -> Vec<ScriptChange> {
            self.changes.clone()
        }
        fn run_gesture(
            &self,
            kind: &str,
            name: &str,
            args: &[String],
            _target: Option<Arc<Agent>>,
        ) {
            self.ran
                .lock()
                .unwrap()
                .push((kind.to_string(), name.to_string(), args.to_vec()));
        }
        fn eval(&self, src: &str, _target: Option<Arc<Agent>>) -> (String, bool) {
            (format!("eval:{src}"), true)
        }
    }

    #[test]
    fn split_args_key_hint_and_code_block_match_go() {
        let names = vec!["first".into(), "rest".into()];
        assert_eq!(split_args(&names, "  one   two three "), vec!["one", "two three"]);
        assert_eq!(split_args(&names, "one"), vec!["one", ""]);

        let combo = format!("{}+shift+p", sb_platform::MOD_KEY);
        assert_eq!(key_hint(&combo), format!("{MOD_LABEL}{SHIFT_LABEL}P"));
        assert!(key_taken(&format!("{}+k", sb_platform::MOD_KEY)));
        assert!(!key_taken(&format!("{}+shift+z", sb_platform::MOD_KEY)));

        let cb = code_block("a\t1\n\nb\n");
        let lines: Vec<String> = cb
            .children()
            .into_iter()
            .filter_map(|n| n.prop_str("text"))
            .collect();
        assert_eq!(lines, vec!["a       1", " ", "b"]);
    }

    #[test]
    fn scripts_tab_palette_bar_and_command_args_work() {
        let hub = Hub::new(BTreeMap::new(), "");
        let mock = Arc::new(MockScriptHost {
            dir: "/tmp/scripts".into(),
            menu: vec![
                ScriptItem {
                    kind: "command".into(),
                    name: "deploy".into(),
                    label: "Deploy env".into(),
                    where_: "deploy.clj".into(),
                    args: vec!["env".into(), "note".into()],
                },
                ScriptItem {
                    kind: "key".into(),
                    name: format!("{}+shift+d", sb_platform::MOD_KEY),
                    label: "Quick deploy".into(),
                    where_: "deploy.clj".into(),
                    args: Vec::new(),
                },
            ],
            regs: vec![RegInfo {
                key: "k1".into(),
                what: "/deploy".into(),
                label: "Deploy env".into(),
                file: "deploy.clj".into(),
                line: 4,
                runs: 1,
                off: false,
                muted: false,
                last_err: String::new(),
            }],
            repos: vec![RepoInfo {
                key: "r1".into(),
                label: "my-repo".into(),
                phrase: "the repository my-repo".into(),
                hash: "abc".into(),
                text: "(sb/toast! \"hi\")".into(),
                approved: false,
                err: String::new(),
            }],
            notices: vec![
                RepoInfo {
                    key: "r1".into(),
                    label: "my-repo".into(),
                    phrase: "the repository my-repo".into(),
                    hash: "abc".into(),
                    text: "(sb/toast! \"hi\")".into(),
                    approved: false,
                    err: String::new(),
                },
                RepoInfo {
                    key: "r2".into(),
                    label: "other".into(),
                    phrase: "the repository other".into(),
                    hash: "def".into(),
                    text: String::new(),
                    approved: false,
                    err: String::new(),
                },
            ],
            changes: vec![ScriptChange {
                name: "deploy.clj".into(),
                old: "(a)".into(),
                new: "(b)".into(),
            }],
            ran: Mutex::new(Vec::new()),
        });

        let bridge = Arc::new(ScriptUiBridge {
            ui: mock.clone(),
            banner_fn: Arc::new(|| "syntax error in bad.clj".into()),
            on_turn_on: Arc::new(|| {}),
            on_set_problem: Arc::new(|_| {}),
            on_ignore_repo: Arc::new(|_, _| {}),
        });
        hub.install_scripts(bridge);
        update_settings(&hub, |s| s.settings_tab = "Scripts".into());

        let vr = View::new(None, hub.clone(), false);
        vr.borrow_mut()
            .install_settings_hooks(Rc::new(DefaultSettingsHooks));
        vr.borrow_mut().body = Some(panel());
        vr.borrow_mut().ui_bar = Some(panel());
        vr.borrow_mut().open_settings();

        let sv = vr.borrow().settings.get::<SettingsView>().unwrap();
        let texts = node_texts(&sv.borrow().pane_box).join("\n");
        for want in [
            "Your scripts",
            "Ask the dispatcher",
            "syntax error in bad.clj",
            "Edited outside Switchboard",
            "/deploy",
            "Deploy env. deploy.clj, line 4. Ran once.",
            "Repository scripts",
            "my-repo",
            "Try a line of script",
        ] {
            assert!(texts.contains(want), "Scripts tab lacks {want:?} in:\n{texts}");
        }

        // Palette items include command, key, reload, try line, repo review, and changes.
        let p_labels: Vec<String> = vr
            .borrow()
            .script_palette_items()
            .into_iter()
            .map(|it| it.label)
            .collect();
        for want in [
            "Deploy env",
            "Quick deploy",
            "Reload scripts",
            "Try a line of script",
            "Review the script in my-repo",
            "Show script changes",
        ] {
            assert!(p_labels.contains(&want.to_string()), "missing palette item {want:?}");
        }

        // draw_bar composes both script banner and pending repo notice (+1 more).
        vr.borrow_mut().draw_bar();
        let bar = vr.borrow().ui_bar.clone().unwrap();
        assert_eq!(bar.prop_f64("height"), Some(2.0 * 34.0 + 6.0));
        let bar_texts = node_texts(&bar).join("\n");
        assert!(bar_texts.contains("syntax error in bad.clj"));
        assert!(bar_texts.contains("The repository my-repo has a script."));
        assert!(bar_texts.contains("1 more repositories have one."));

        // Verb with all args runs immediately.
        assert!(vr.borrow_mut().run_script_verb("/deploy prod ship it"));
        assert_eq!(
            mock.ran.lock().unwrap().as_slice(),
            &[(
                "command".to_string(),
                "deploy".to_string(),
                vec!["prod".to_string(), "ship it".to_string()]
            )]
        );

        // Verb with missing arg opens arg dialog.
        assert!(vr.borrow_mut().run_script_verb("/deploy prod"));
        let dlg = vr.borrow().dialog.clone().expect("arg dialog");
        assert!(node_texts(&dlg).contains(&"Deploy env".to_string()));
    }
}
