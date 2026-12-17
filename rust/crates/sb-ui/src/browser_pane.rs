//! Port of browser_pane.go: live screencast pane showing a session's headless Chrome tab,
//! forwarding clicks, drags, scroll wheel, and keyboard input over `sb-browser`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use caution::{
    dock_panel, glass, hstack, image as caution_image, label, panel, term_grid, vstack, Align, Dock, Fit, Node,
    Session, A,
};
use crossbeam_channel::{bounded, Sender};
use parking_lot::Mutex;
use sb_browser::{
    browser_allowed as browser_meta_allowed, contained_point, BrowserHost, FrameMeta, MouseKind, SessionBrowser,
    BROWSER_H, BROWSER_W, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT,
};
use sb_core::{Agent, Hub};

use crate::changes_view::CHANGES_TOP_H;
use crate::focus::FocusView;
use crate::icons::{IC_BACK, IC_SEARCH};
use crate::measure::{icon, icon_button, text_w};
use crate::view::{clip, View};

pub const BROWSER_LABEL: &str = "Browser";
pub const FRAME_EVERY: Duration = Duration::from_millis(100);

/// Go `(*View).browserAllowed`.
pub fn browser_allowed(hub: &Hub, a: &Arc<Agent>) -> bool {
    if Arc::ptr_eq(a, &hub.dispatcher) {
        return false;
    }
    let m = a.snapshot().meta;
    browser_meta_allowed(&m.host, m.cloud.is_some())
}

/// Type alias for the browser host keyed by `Agent::uid`.
pub type SessionBrowserHost = BrowserHost<u64>;

struct FrameGateState {
    frame: Vec<u8>,
    meta: FrameMeta,
    pending: bool,
    last: Option<Instant>,
}

/// Go `frameGate`: throttles incoming screencast frames to at most one every `FRAME_EVERY`.
pub struct FrameGate {
    inner: Mutex<FrameGateState>,
}

impl Default for FrameGate {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameGate {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(FrameGateState {
                frame: Vec::new(),
                meta: FrameMeta::default(),
                pending: false,
                last: None,
            }),
        }
    }

    pub fn offer(
        self: &Arc<Self>,
        frame: &[u8],
        meta: &FrameMeta,
        show: Arc<dyn Fn(Vec<u8>, FrameMeta) + Send + Sync>,
    ) {
        let wait = {
            let mut g = self.inner.lock();
            g.frame = frame.to_vec();
            g.meta = meta.clone();
            if g.pending {
                return;
            }
            g.pending = true;
            match g.last {
                Some(last) => FRAME_EVERY.saturating_sub(last.elapsed()),
                None => Duration::ZERO,
            }
        };
        let gate = self.clone();
        let timer = sb_core::signal::Timer::after(wait, move || {
            let (frame, meta) = {
                let mut g = gate.inner.lock();
                let frame = std::mem::take(&mut g.frame);
                let meta = g.meta.clone();
                g.pending = false;
                g.last = Some(Instant::now());
                (frame, meta)
            };
            show(frame, meta);
        });
        std::mem::forget(timer);
    }
}

type QueueJob = Box<dyn FnOnce() + Send>;

/// Go `browserPane`: header chip + full-pane live browser viewer inside a `FocusView`.
pub struct BrowserPane {
    hub: Arc<Hub>,
    agent: Arc<Agent>,
    browsers: Option<Arc<SessionBrowserHost>>,
    pub chip: Node,
    pub node: Option<Node>,
    url: Option<Node>,
    title: Option<Node>,
    img: Option<Node>,
    glass: Option<Node>,
    keys: Option<Node>,
    note: Option<Node>,
    pub w: f64,
    sb: Option<Arc<SessionBrowser<u64>>>,
    queue: Option<Sender<QueueJob>>,
    gen: u64,
    css_w: f64,
    css_h: f64,
    box_w: f64,
    box_h: f64,
    down: bool,
    caster: Arc<AtomicU64>,
    on_fit_head: Option<Rc<dyn Fn()>>,
    on_before_open: Option<Rc<dyn Fn()>>,
    host_node: Option<Node>,
}

impl BrowserPane {
    /// Go `newBrowserPane(f)`.
    pub fn new(
        hub: Arc<Hub>,
        agent: Arc<Agent>,
        browsers: Option<Arc<SessionBrowserHost>>,
        on_fit_head: Option<Rc<dyn Fn()>>,
        on_before_open: Option<Rc<dyn Fn()>>,
    ) -> Rc<RefCell<Self>> {
        let chip = panel().h(28.0).w(0.0);
        let allowed = browser_allowed(&hub, &agent);
        let p = Rc::new(RefCell::new(Self {
            hub,
            agent,
            browsers,
            chip: chip.clone(),
            node: None,
            url: None,
            title: None,
            img: None,
            glass: None,
            keys: None,
            note: None,
            w: 0.0,
            sb: None,
            queue: None,
            gen: 0,
            css_w: BROWSER_W as f64,
            css_h: BROWSER_H as f64,
            box_w: 0.0,
            box_h: 0.0,
            down: false,
            caster: Arc::new(AtomicU64::new(0)),
            on_fit_head,
            on_before_open,
            host_node: None,
        }));
        if !allowed {
            return p;
        }
        let w = text_w(BROWSER_LABEL, 12.0, false) + 40.0;
        p.borrow_mut().w = w;
        let p2 = p.clone();
        chip.clips().radius(7.0).bg("$panelAlt").border("$edgeSoft", 1.0).kids([
            hstack()
                .gap(6.0)
                .align(Align::Center)
                .anchor(A::new().left(9.0).center_y(0.0))
                .kids([
                    icon(IC_SEARCH, 13.0, "$inkDim"),
                    label(BROWSER_LABEL).font_size(12.0).weight(550).color("$inkDim"),
                ]),
            glass()
                .hover_fill("$hover")
                .anchor(A::fill())
                .tip("The page this session's browser shows")
                .on_pick(move |_, _, _| BrowserPane::toggle(&p2)),
        ]);
        BrowserPane::sync_chip(&p);
        p
    }

    pub fn set_host_node(&mut self, host: Node) {
        self.host_node = Some(host);
    }

    pub fn used(&self) -> Option<Arc<SessionBrowser<u64>>> {
        if !browser_allowed(&self.hub, &self.agent) {
            return None;
        }
        self.browsers.as_ref()?.existing(&self.agent.uid)
    }

    /// Go `(*browserPane).syncChip`.
    pub fn sync_chip(this: &Rc<RefCell<Self>>) {
        let on_fit = {
            let p = this.borrow();
            if p.w == 0.0 {
                return;
            }
            if p.used().is_some() {
                p.chip.w(p.w);
            } else {
                p.chip.w(0.0);
            }
            p.on_fit_head.clone()
        };
        if let Some(f) = on_fit {
            f();
        }
    }

    /// Go `(*browserPane).isOpen`.
    pub fn is_open(&self) -> bool {
        self.node.as_ref().is_some_and(|n| n.parent().is_some())
    }

    /// Go `(*browserPane).toggle`.
    pub fn toggle(this: &Rc<RefCell<Self>>) {
        if this.borrow().is_open() {
            BrowserPane::close(this);
        } else {
            BrowserPane::open(this);
        }
    }

    /// Go `(*browserPane).open`.
    pub fn open(this: &Rc<RefCell<Self>>) {
        let Some(sb) = this.borrow().used() else {
            return;
        };
        if this.borrow().node.is_none() {
            BrowserPane::build(this);
        }
        if let Some(before) = this.borrow().on_before_open.clone() {
            before();
        }
        let (node, host, keys, gen, session, tx, caster) = {
            let mut p = this.borrow_mut();
            let node = p.node.clone().expect("built");
            let host = p.host_node.clone();
            let keys = p.keys.clone().expect("built");
            p.sb = Some(sb.clone());
            p.gen += 1;
            let gen = p.gen;
            let (tx, rx) = bounded::<QueueJob>(64);
            p.queue = Some(tx.clone());
            let caster = Arc::new(AtomicU64::new(0));
            p.caster = caster.clone();
            std::thread::spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            });
            let session = host.as_ref().and_then(|h| h.session()).or_else(|| p.chip.session());
            (node, host, keys, gen, session, tx, caster)
        };
        if let Some(h) = host {
            h.add(node);
        }
        this.borrow().sync_status();
        keys.focus();

        if let Some(s) = session {
            let pinned = s.pin(this.clone());
            {
                let pinned_m = pinned.clone();
                let timer = sb_core::signal::Timer::after(Duration::from_millis(200), move || {
                    pinned_m.update(move |pane| {
                        if pane.borrow().gen == gen {
                            BrowserPane::measure(pane);
                        }
                    });
                });
                std::mem::forget(timer);
            }
            let show: Arc<dyn Fn(Vec<u8>, FrameMeta) + Send + Sync> = Arc::new(move |frame, meta| {
                let src = format!(
                    "data:image/jpeg;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(&frame)
                );
                pinned.update(move |pane| {
                    {
                        let mut p = pane.borrow_mut();
                        if p.gen != gen || !p.is_open() {
                            return;
                        }
                        if meta.device_width > 0.0 {
                            p.css_w = meta.device_width;
                            p.css_h = meta.device_height;
                        }
                        if let Some(img) = &p.img {
                            img.set_src(&src);
                        }
                    }
                    BrowserPane::measure(pane);
                });
            });
            let gate = Arc::new(FrameGate::new());
            let sb2 = sb.clone();
            let _ = tx.send(Box::new(move || {
                let gate2 = gate.clone();
                let show2 = show.clone();
                let (id, _) = sb2.cast(Arc::new(move |frame, meta| {
                    gate2.offer(frame, meta, show2.clone());
                }));
                caster.store(id, Ordering::SeqCst);
            }));
        }
    }

    /// Go `(*browserPane).close`.
    pub fn close(this: &Rc<RefCell<Self>>) {
        let mut p = this.borrow_mut();
        if !p.is_open() {
            return;
        }
        if let Some(n) = &p.node {
            n.remove();
        }
        p.stop();
    }

    /// Go `(*browserPane).stop`.
    pub fn stop(&mut self) {
        let Some(tx) = self.queue.take() else {
            return;
        };
        let sb = self.sb.take();
        self.gen += 1;
        self.down = false;
        let caster = self.caster.clone();
        std::thread::spawn(move || {
            if let Some(sb) = sb {
                let _ = tx.send(Box::new(move || {
                    sb.stop_cast(caster.load(Ordering::SeqCst));
                }));
            }
            drop(tx);
        });
    }

    /// Go `(*browserPane).syncStatus`.
    pub fn sync_status(&self) {
        if self.node.is_none() {
            return;
        }
        let Some(sb) = self.used() else {
            return;
        };
        let (mut url, err) = sb.status();
        if url.is_empty() {
            url = "about:blank".into();
        }
        if let Some(u) = &self.url {
            u.set_text(&url);
        }
        if let Some(note) = &self.note {
            note.set_text(err.as_deref().unwrap_or(""));
        }
    }

    /// Go `(*browserPane).measure`.
    pub fn measure(this: &Rc<RefCell<Self>>) {
        let Some(gl) = this.borrow().glass.clone() else {
            return;
        };
        let this2 = this.clone();
        gl.bounds(move |_, _, w, h| {
            let mut p = this2.borrow_mut();
            p.box_w = w;
            p.box_h = h;
        });
    }

    fn page(&self, x: f64, y: f64) -> (f64, f64, bool) {
        contained_point(x, y, self.box_w, self.box_h, self.css_w, self.css_h)
    }

    fn send(&self, f: impl FnOnce(&SessionBrowser<u64>) + Send + 'static) {
        let (Some(tx), Some(sb)) = (&self.queue, &self.sb) else {
            return;
        };
        let sb = sb.clone();
        let _ = tx.try_send(Box::new(move || f(&sb)));
    }

    fn build(this: &Rc<RefCell<Self>>) {
        let m = this.borrow().agent.snapshot().meta;
        let title_n = label(format!("{BROWSER_LABEL} · {}", clip(&m.title, 40)))
            .font_size(15.0)
            .weight(650);
        let url_n = label("").font_size(12.0).color("$inkFaint").mono();
        let back_btn = icon_button(IC_BACK, "Back to the conversation", {
            let this = this.clone();
            move || BrowserPane::close(&this)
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
                .kids([title_n.clone(), url_n.clone()]),
        ]);
        let img = caution_image("").fit(Fit::Contain).anchor(A::fill());
        let keys = term_grid()
            .term_colors("#00000000", "#00000000")
            .anchor(A::fill())
            .on_term_input({
                let this = this.clone();
                move |inp| {
                    let mut mods = 0i64;
                    if inp.alt {
                        mods |= MOD_ALT;
                    }
                    if inp.ctrl {
                        mods |= MOD_CTRL;
                    }
                    if inp.meta {
                        mods |= MOD_META;
                    }
                    if inp.shift {
                        mods |= MOD_SHIFT;
                    }
                    let p = this.borrow();
                    if !inp.text.is_empty() {
                        let text = inp.text.clone();
                        p.send(move |sb| {
                            let _ = sb.insert_text(&text);
                        });
                    } else if !inp.key.is_empty() {
                        let key = inp.key.clone();
                        p.send(move |sb| {
                            let _ = sb.key(&key, mods);
                        });
                    }
                }
            });

        let gl = glass()
            .anchor(A::fill())
            .on_pick({
                let this = this.clone();
                let keys = keys.clone();
                move |x, y, _| {
                    keys.focus();
                    BrowserPane::measure(&this);
                    let mut p = this.borrow_mut();
                    let (px, py, ok) = p.page(x, y);
                    if ok {
                        p.down = true;
                        p.send(move |sb| {
                            let _ = sb.mouse(MouseKind::Moved, px, py);
                            let _ = sb.mouse(MouseKind::Pressed, px, py);
                        });
                    }
                }
            })
            .on_drag_to({
                let this = this.clone();
                move |x, y| {
                    let p = this.borrow();
                    let (px, py, ok) = p.page(x, y);
                    if ok && p.down {
                        p.send(move |sb| {
                            let _ = sb.mouse(MouseKind::Moved, px, py);
                        });
                    }
                }
            })
            .on_drop({
                let this = this.clone();
                move |x, y| {
                    let mut p = this.borrow_mut();
                    if !p.down {
                        return;
                    }
                    p.down = false;
                    let (px, py, _) = p.page(x, y);
                    p.send(move |sb| {
                        let _ = sb.mouse(MouseKind::Released, px, py);
                    });
                }
            })
            .on_wheel({
                let this = this.clone();
                move |x, y, dx, dy| {
                    let p = this.borrow();
                    let (px, py, ok) = p.page(x, y);
                    if ok {
                        p.send(move |sb| {
                            let _ = sb.wheel(px, py, dx, dy);
                        });
                    }
                }
            });

        let note = label("")
            .font_size(13.0)
            .color("$inkDim")
            .anchor(A::new().left(24.0).right(24.0).center_y(0.0));
        let view = panel()
            .dock(Dock::Fill)
            .clips()
            .bg("$bg")
            .kids([keys.clone(), img.clone(), gl.clone(), note.clone()]);
        let node = panel().bg("$bg").anchor(A::fill()).kids([dock_panel().anchor(A::fill()).kids([
            top,
            panel().dock(Dock::Top).h(1.0).bg("$edgeSoft"),
            view,
        ])]);

        let mut p = this.borrow_mut();
        p.title = Some(title_n);
        p.url = Some(url_n);
        p.img = Some(img);
        p.keys = Some(keys);
        p.glass = Some(gl);
        p.note = Some(note);
        p.node = Some(node);
    }
}

/// Helper matching Go `(*Hub).browserChanged` for any active `BrowserPane`.
pub fn notify_browser_changed(session: &Session, pane: &Rc<RefCell<BrowserPane>>) {
    let pinned = session.pin(pane.clone());
    pinned.update(|p| {
        BrowserPane::sync_chip(p);
        p.borrow().sync_status();
    });
}

impl View {
    /// Port of Go `(v *View) browserAllowed(a *Agent) bool`.
    pub fn browser_allowed(&self, a: &Arc<Agent>) -> bool {
        browser_allowed(&self.hub, a)
    }

    /// Port of Go `(v *View) browserOpen() bool`.
    pub fn browser_open(&self) -> bool {
        self.focus
            .get::<FocusView>()
            .and_then(|fv| fv.borrow().web.clone())
            .is_some_and(|w| w.borrow().is_open())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sb_core::Meta;
    use std::collections::BTreeMap;

    #[test]
    fn browser_allowed_for_local_non_cloud_non_dispatcher() {
        let hub = Hub::new(BTreeMap::new(), "");
        assert!(!browser_allowed(&hub, &hub.dispatcher));
        let local = Agent::new(Arc::downgrade(&hub), Meta { cwd: "/tmp".into(), ..Default::default() });
        assert!(browser_allowed(&hub, &local));
        let remote = Agent::new(Arc::downgrade(&hub), Meta { host: "box".into(), ..Default::default() });
        assert!(!browser_allowed(&hub, &remote));
    }

    #[test]
    fn browser_pane_chip_hidden_until_used() {
        let hub = Hub::new(BTreeMap::new(), "");
        let a = Agent::new(Arc::downgrade(&hub), Meta { title: "Demo".into(), cwd: "/tmp".into(), ..Default::default() });
        let pane = BrowserPane::new(hub, a, None, None, None);
        assert_eq!(pane.borrow().chip.prop_f64("width"), Some(0.0));
        assert!(!pane.borrow().is_open());
    }
}
