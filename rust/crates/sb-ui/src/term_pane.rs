//! Port of term_pane.go (and term_pane_windows.go): embedded per-session terminal pane
//! backed directly by `caution-term`'s concrete `caution` SDK (`Window`, `Tab`, `view_menu`),
//! with header chip, tab strip auto-hide (`fit`), menus, and theme/title restoration.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use caution::{dock_panel, glass, hstack, label, panel, vstack, Align, Dock, Menu, MenuItem, Node, Session, A};
use caution_term::{
    load_fonts, view_menu, Options as TermOptions, Tab as TermTab, Window as TermWindow,
    WindowOptions as TermWindowOptions, DEFAULT_FONTS, DEFAULT_FONT_SIZE,
};
use sb_core::{Agent, Hub, Meta, Settings};

use crate::changes_view::CHANGES_TOP_H;
use crate::focus::FocusView;
use crate::icons::{IC_BACK, IC_TERMINAL};
use crate::look::theme_tokens_for;
use crate::measure::{icon, icon_button, text_w};
use crate::view::{clip, View, MOD_LABEL};

pub const TERM_LABEL: &str = "Terminal";

/// Go `termFonts`.
pub fn term_fonts() -> &'static [String] {
    static FONTS: OnceLock<Vec<String>> = OnceLock::new();
    FONTS.get_or_init(|| load_fonts(DEFAULT_FONTS))
}

/// Go `termDir`: prefers worktree over cwd.
pub fn term_dir(m: &Meta) -> &str {
    if !m.worktree.is_empty() {
        &m.worktree
    } else {
        &m.cwd
    }
}

/// Go `(*View).termAllowed`.
pub fn term_allowed(hub: &Hub, a: &Arc<Agent>) -> bool {
    #[cfg(windows)]
    {
        let _ = (hub, a);
        return false;
    }
    #[cfg(not(windows))]
    {
        if Arc::ptr_eq(a, &hub.dispatcher) {
            return false;
        }
        let m = a.snapshot().meta;
        m.host.is_empty() && m.cloud.is_none() && !term_dir(&m).is_empty()
    }
}

/// Go `loginShell`.
pub fn login_shell() -> Vec<String> {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/zsh".to_string());
    vec![shell, "-l".into()]
}

/// Go `sessionTerm`: a session's persistent `caution_term::Window` + root node.
pub struct SessionTerm {
    pub w: TermWindow,
    pub node: Node,
    pub opts: TermOptions,
}

impl SessionTerm {
    /// Go `(*sessionTerm).fit`: hides the 32px tab strip above the grid when only one tab is open.
    pub fn fit(&self) {
        let top = if self.w.tabs().len() > 1 { 0.0 } else { -32.0 };
        self.node.anchor(A::new().left(0.0).right(0.0).top(top).bottom(0.0));
    }

    pub fn close_all(&self) {
        for t in self.w.tabs() {
            self.w.close(&t);
        }
    }
}

/// Per-View store of persistent `SessionTerm` instances, keyed by `Agent::uid`.
#[derive(Default)]
pub struct TermStore {
    pub terms: HashMap<u64, Rc<RefCell<SessionTerm>>>,
    pub term_size: f64,
    pub term_look: String,
    pub term_menu: bool,
}

impl TermStore {
    pub fn new() -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self::default()))
    }

    /// Go `(*View).sessionTerm(a)`: requires an attached `Session`.
    pub fn session_term(
        this: &Rc<RefCell<Self>>,
        session: &Session,
        a: &Arc<Agent>,
        set: &Settings,
        on_empty: impl Fn() + 'static,
        on_change: impl Fn() + 'static,
    ) -> Rc<RefCell<SessionTerm>> {
        if let Some(st) = this.borrow().terms.get(&a.uid).cloned() {
            return st;
        }
        let tokens = theme_tokens_for(set, &set.theme);
        let fg = tokens.get("ink").cloned().unwrap_or_else(|| "#e6e8ec".into());
        let bg = tokens.get("bg").cloned().unwrap_or_else(|| "#111317".into());
        let font_size = {
            let s = this.borrow().term_size;
            if s == 0.0 { DEFAULT_FONT_SIZE } else { s }
        };
        let look = this.borrow().term_look.clone();
        let dir = term_dir(&a.snapshot().meta).into();
        let opts = TermOptions { argv: login_shell(), dir, env: Vec::new() };

        let holder: Rc<RefCell<Option<Rc<RefCell<SessionTerm>>>>> = Rc::new(RefCell::new(None));
        let holder2 = holder.clone();
        let on_change: Rc<dyn Fn()> = Rc::new(on_change);
        let on_change2 = on_change.clone();

        let w = TermWindow::new(
            session,
            TermWindowOptions {
                fonts: term_fonts().to_vec(),
                font_size,
                look,
                fg,
                bg,
                on_empty: Some(Rc::new(on_empty)),
                on_change: Some(Rc::new(move || {
                    if let Some(st) = holder2.borrow().as_ref() {
                        st.borrow().fit();
                    }
                    on_change2();
                })),
            },
        );
        let node = w.node();
        let st = Rc::new(RefCell::new(SessionTerm { w: w.clone(), node, opts: opts.clone() }));
        *holder.borrow_mut() = Some(st.clone());
        this.borrow_mut().terms.insert(a.uid, st.clone());
        let _ = w.open(opts);
        st.borrow().fit();
        st
    }

    /// Go `(*View).dropTerm(a)`.
    pub fn drop_term(&mut self, a: &Agent) {
        if let Some(st) = self.terms.remove(&a.uid) {
            st.borrow().close_all();
        }
    }

    /// Go `(*View).termMenus`: menu bar shown while the terminal pane is open.
    pub fn term_menus(
        this: &Rc<RefCell<Self>>,
        agent_uid: u64,
        on_check_updates: impl Fn() + 'static,
        on_open_settings: impl Fn() + 'static,
        on_set_menus: impl Fn() + 'static,
    ) -> Vec<Menu> {
        let Some(st) = this.borrow().terms.get(&agent_uid).cloned() else {
            return Vec::new();
        };
        let w = st.borrow().w.clone();
        let opts = st.borrow().opts.clone();
        let on_set_menus: Rc<dyn Fn()> = Rc::new(on_set_menus);

        let active = |f: fn(&Rc<TermTab>)| {
            let w = w.clone();
            move || {
                if let Some(t) = w.active() {
                    f(&t);
                }
            }
        };

        vec![
            Menu::new(
                "Switchboard",
                [
                    MenuItem::new("Check for Updates…", on_check_updates),
                    MenuItem::new("Settings…", on_open_settings),
                ],
            )
            .app(),
            Menu::new(
                "Shell",
                [
                    MenuItem::new("New Tab", {
                        let w = w.clone();
                        let opts = opts.clone();
                        move || {
                            let _ = w.open(opts.clone());
                        }
                    })
                    .key("cmd+t"),
                    MenuItem::new("Close Tab", {
                        let w = w.clone();
                        move || {
                            if let Some(t) = w.active() {
                                w.close(&t);
                            }
                        }
                    })
                    .key("cmd+w"),
                    MenuItem::sep(),
                    MenuItem::new("Next Tab", {
                        let w = w.clone();
                        move || w.step(1)
                    })
                    .key("cmd+shift+]"),
                    MenuItem::new("Previous Tab", {
                        let w = w.clone();
                        move || w.step(-1)
                    })
                    .key("cmd+shift+["),
                ],
            ),
            Menu::new(
                "Edit",
                [
                    MenuItem::new("Copy", active(|t| {
                        let _ = t.copy_selection();
                    }))
                    .key("cmd+c"),
                    MenuItem::new("Paste", active(|t| t.paste_clipboard())).key("cmd+v"),
                    MenuItem::sep(),
                    MenuItem::new("Clear Scrollback", active(|t| t.clear_scrollback())).key("cmd+k"),
                ],
            ),
            view_menu(&w, {
                let w = w.clone();
                let this = this.clone();
                move || {
                    {
                        let mut s = this.borrow_mut();
                        s.term_size = w.font_size();
                        s.term_look = w.look();
                    }
                    on_set_menus();
                }
            }),
        ]
    }
}

/// Go `termPane`: header chip + full-pane embedded terminal inside a `FocusView`.
pub struct TermPane {
    hub: Arc<Hub>,
    agent: Arc<Agent>,
    store: Rc<RefCell<TermStore>>,
    pub chip: Node,
    pub node: Option<Node>,
    hold: Option<Node>,
    pub w: f64,
    host_node: Option<Node>,
    session: Option<Session>,
    on_before_open: Option<Rc<dyn Fn()>>,
    on_restore_look: Option<Rc<dyn Fn()>>,
    on_sync_menus: Option<Rc<dyn Fn()>>,
    get_settings: Rc<dyn Fn() -> Settings>,
}

impl TermPane {
    /// Go `newTermPane(f)`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        hub: Arc<Hub>,
        agent: Arc<Agent>,
        store: Rc<RefCell<TermStore>>,
        session: Option<Session>,
        get_settings: Rc<dyn Fn() -> Settings>,
        on_before_open: Option<Rc<dyn Fn()>>,
        on_restore_look: Option<Rc<dyn Fn()>>,
        on_sync_menus: Option<Rc<dyn Fn()>>,
    ) -> Rc<RefCell<Self>> {
        let chip = panel().h(28.0).w(0.0);
        let allowed = term_allowed(&hub, &agent);
        let p = Rc::new(RefCell::new(Self {
            hub,
            agent,
            store,
            chip: chip.clone(),
            node: None,
            hold: None,
            w: 0.0,
            host_node: None,
            session,
            on_before_open,
            on_restore_look,
            on_sync_menus,
            get_settings,
        }));
        if !allowed {
            return p;
        }
        let w = text_w(TERM_LABEL, 12.0, false) + 40.0;
        p.borrow_mut().w = w;
        let p2 = p.clone();
        chip.w(w).clips().radius(7.0).bg("$panelAlt").border("$edgeSoft", 1.0).kids([
            hstack()
                .gap(6.0)
                .align(Align::Center)
                .anchor(A::new().left(9.0).center_y(0.0))
                .kids([
                    icon(IC_TERMINAL, 13.0, "$inkDim"),
                    label(TERM_LABEL).font_size(12.0).weight(550).color("$inkDim"),
                ]),
            glass()
                .hover_fill("$hover")
                .anchor(A::fill())
                .tip(format!("A shell in this session's folder ({MOD_LABEL}T)"))
                .on_pick(move |_, _, _| TermPane::toggle(&p2)),
        ]);
        p
    }

    pub fn set_host_node(&mut self, host: Node) {
        self.host_node = Some(host);
    }

    /// Go `(*termPane).isOpen`.
    pub fn is_open(&self) -> bool {
        self.node.as_ref().is_some_and(|n| n.parent().is_some())
    }

    /// Go `(*termPane).toggle`.
    pub fn toggle(this: &Rc<RefCell<Self>>) {
        if this.borrow().is_open() {
            TermPane::close(this);
        } else {
            TermPane::open(this);
        }
    }

    /// Go `(*termPane).open`.
    pub fn open(this: &Rc<RefCell<Self>>) {
        let session = {
            let p = this.borrow();
            if !term_allowed(&p.hub, &p.agent) {
                return;
            }
            p.session.clone().or_else(|| p.chip.session())
        };
        let Some(session) = session else {
            return;
        };
        if this.borrow().node.is_none() {
            TermPane::build(this);
        }
        let (store, agent, set, on_before, on_restore, on_sync) = {
            let p = this.borrow();
            (
                p.store.clone(),
                p.agent.clone(),
                (p.get_settings)(),
                p.on_before_open.clone(),
                p.on_restore_look.clone(),
                p.on_sync_menus.clone(),
            )
        };
        let st = TermStore::session_term(
            &store,
            &session,
            &agent,
            &set,
            {
                let this = this.clone();
                let store = store.clone();
                let uid = agent.uid;
                move || {
                    store.borrow_mut().terms.remove(&uid);
                    if this.borrow().is_open() {
                        TermPane::close(&this);
                    }
                }
            },
            {
                let on_restore = on_restore.clone();
                move || {
                    if let Some(f) = &on_restore {
                        f();
                    }
                }
            },
        );
        if let Some(before) = on_before {
            before();
        }
        {
            let p = this.borrow();
            let st_node = st.borrow().node.clone();
            st_node.remove();
            if let Some(hold) = &p.hold {
                hold.add(st_node);
            }
            if let (Some(host), Some(node)) = (&p.host_node, &p.node) {
                host.add(node.clone());
            }
        }
        st.borrow().w.step(0);
        if let Some(sync) = on_sync {
            sync();
        }
    }

    /// Go `(*termPane).close`.
    pub fn close(this: &Rc<RefCell<Self>>) {
        let (on_restore, on_sync) = {
            let p = this.borrow();
            if !p.is_open() {
                return;
            }
            if let Some(n) = &p.node {
                n.remove();
            }
            (p.on_restore_look.clone(), p.on_sync_menus.clone())
        };
        if let Some(f) = on_restore {
            f();
        }
        if let Some(f) = on_sync {
            f();
        }
    }

    fn build(this: &Rc<RefCell<Self>>) {
        let m = this.borrow().agent.snapshot().meta;
        let back_btn = icon_button(IC_BACK, "Back to the conversation", {
            let this = this.clone();
            move || TermPane::close(&this)
        });
        let top = panel().dock(Dock::Top).h(CHANGES_TOP_H).bg("$titlebar").kids([
            hstack()
                .gap(8.0)
                .align(Align::Center)
                .anchor(A::new().left(14.0).center_y(0.0))
                .kids([back_btn]),
            vstack()
                .gap(3.0)
                .anchor(A::new().left(58.0).right(14.0).center_y(0.0))
                .kids([
                    label(format!("{TERM_LABEL} · {}", clip(&m.title, 40))).font_size(15.0).weight(650),
                    label(term_dir(&m)).font_size(12.0).color("$inkFaint"),
                ]),
        ]);
        let hold = panel().dock(Dock::Fill).clips();
        let node = panel().bg("$bg").anchor(A::fill()).kids([dock_panel().anchor(A::fill()).kids([
            top,
            panel().dock(Dock::Top).h(1.0).bg("$edgeSoft"),
            hold.clone(),
        ])]);
        let mut p = this.borrow_mut();
        p.hold = Some(hold);
        p.node = Some(node);
    }
}

impl View {
    /// Port of Go `(v *View) restoreLook()`.
    pub fn restore_look(&self) {
        if let Some(s) = &self.s {
            s.set_theme(theme_tokens_for(&self.set, &self.set.theme));
            s.set_title(&self.win_title);
        }
    }

    /// Port of Go `(v *View) termOpen() bool`.
    pub fn term_open(&self) -> bool {
        self.focus
            .get::<FocusView>()
            .and_then(|fv| fv.borrow().term.clone())
            .is_some_and(|t| t.borrow().is_open())
    }

    /// Port of Go `(v *View) openTerm()`.
    pub fn open_term(&self) {
        if let Some(t) = self.focus.get::<FocusView>().and_then(|fv| fv.borrow().term.clone()) {
            if !t.borrow().is_open() {
                TermPane::open(&t);
            }
        }
    }

    /// Port of Go `(v *View) syncMenus()`.
    pub fn sync_menus(&mut self) {
        let open = self.term_open();
        if open != self.term_menu {
            self.term_menu = open;
            self.set_menus();
        }
    }

    /// Port of Go `(v *View) setMenus()`.
    pub fn set_menus(&self) {
        if !self.sample {
            if let Some(s) = &self.s {
                s.set_menu(self.menus());
            }
        }
    }

    /// Port of Go `(v *View) dropTerm(a *Agent)`.
    pub fn drop_term(&mut self, a: &Arc<Agent>) {
        if let Some(fv) = self.focus.get::<FocusView>() {
            let (same, term, store) = {
                let f = fv.borrow();
                (Arc::ptr_eq(&f.agent, a), f.term.clone(), f.ui.term_store.clone())
            };
            if same {
                if let Some(t) = term {
                    if t.borrow().is_open() {
                        TermPane::close(&t);
                    }
                }
            }
            store.borrow_mut().drop_term(a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn term_dir_prefers_worktree() {
        let m = Meta { cwd: "/a".into(), worktree: "/b".into(), ..Default::default() };
        assert_eq!(term_dir(&m), "/b");
        let m2 = Meta { cwd: "/a".into(), ..Default::default() };
        assert_eq!(term_dir(&m2), "/a");
    }

    #[test]
    fn term_allowed_rules() {
        let hub = Hub::new(BTreeMap::new(), "");
        assert!(!term_allowed(&hub, &hub.dispatcher));
        let local = Agent::new(Arc::downgrade(&hub), Meta { cwd: "/tmp".into(), ..Default::default() });
        #[cfg(not(windows))]
        assert!(term_allowed(&hub, &local));
        let remote = Agent::new(Arc::downgrade(&hub), Meta { host: "srv".into(), cwd: "/tmp".into(), ..Default::default() });
        assert!(!term_allowed(&hub, &remote));
    }

    #[test]
    fn term_pane_chip_width() {
        let hub = Hub::new(BTreeMap::new(), "");
        let a = Agent::new(Arc::downgrade(&hub), Meta { cwd: "/tmp".into(), title: "Work".into(), ..Default::default() });
        let pane = TermPane::new(hub, a, TermStore::new(), None, Rc::new(Settings::defaults), None, None, None);
        #[cfg(not(windows))]
        assert!(pane.borrow().chip.prop_f64("width").unwrap() > 40.0);
        assert!(!pane.borrow().is_open());
    }
}
