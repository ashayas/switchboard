//! Concrete caution adapter, porting cterm v0.3.6 (`window.go`, `term.go`,
//! `render.go`, `view.go`, `menu.go`, `launch.go`) against `caution/API.md`.
use crate::{
    grid::{self, Grid},
    keys, looks, mouse,
    selection::{Pos, Selection},
    Emulator, Options, DEFAULT_FONT_SIZE,
};
use caution::{CursorShape, Dock, Menu, MenuItem, Node, Session, TermCursor, TermRun, TextOpts, A};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

const FAMILY: &str = "term";
const SEP_W: f64 = 9.0;
const RENDER_QUIET: Duration = Duration::from_millis(2);
const RENDER_MAX: Duration = Duration::from_millis(16);

#[derive(Default)]
pub struct WindowOptions {
    pub fonts: Vec<String>,
    pub font_size: f64,
    pub look: String,
    pub fg: String,
    pub bg: String,
    pub on_empty: Option<Rc<dyn Fn()>>,
    pub on_change: Option<Rc<dyn Fn()>>,
}

struct Centred {
    label: Node,
    text_w: f64,
    left: f64,
    right: f64,
    is_tab: bool,
}

#[derive(Clone)]
pub struct Window(Rc<WindowData>);

struct WindowData {
    session: Session,
    fg: String,
    bg: String,
    fonts: bool,
    ink: RefCell<String>,
    size: Cell<f64>,
    look: RefCell<String>,
    on_empty: Option<Rc<dyn Fn()>>,
    on_change: Option<Rc<dyn Fn()>>,

    tabs: RefCell<Vec<Rc<Tab>>>,
    active: Cell<usize>,

    root: Node,
    layer: Node,
    strip: Node,
    heading: Node,
    bar: Node,
    row: Node,
    centred: RefCell<Vec<Centred>>,
}

pub struct Tab {
    session: Session,
    owner: Weak<WindowData>,
    grid: Node,
    options: Options,
    state: RefCell<TabState>,
}

struct TabState {
    pty: Option<crate::Term>,
    grid: Grid,
    selection: Selection,
    title: String,
    frame: String,
    input: String,
    bytes: Vec<u8>,
    cols: u16,
    rows: u16,
    restarting: bool,
    generation: u64,
    pending: Arc<AtomicBool>,
}

impl Window {
    pub fn new(session: &Session, mut o: WindowOptions) -> Self {
        let size = crate::clamp_font_size(if o.font_size == 0.0 {
            DEFAULT_FONT_SIZE
        } else {
            o.font_size
        });
        if o.fg.is_empty() {
            o.fg = "#ffffff".into();
        }
        if o.bg.is_empty() {
            o.bg = "#282c34".into();
        }
        let fonts = !o.fonts.is_empty();
        if fonts {
            session.add_font(FAMILY, o.fonts.iter().map(String::as_str));
        }
        let heading = caution::label("").font_size(13.0).weight(600);
        let strip = caution::panel()
            .bg(&o.bg)
            .h(32.0)
            .dock(Dock::Top)
            .window_drag()
            .kids([heading.clone()]);
        let bar = caution::hstack().pad(2.0).anchor(A::FILL);
        let row = caution::panel()
            .bg(&o.bg)
            .h(36.0)
            .dock(Dock::Top)
            .kids([caution::panel()
                .radius(8.0)
                .bg("#0000002e")
                .anchor(A {
                    left: Some(8.0),
                    right: Some(8.0),
                    top: Some(2.0),
                    bottom: Some(6.0),
                    ..A::default()
                })
                .kids([bar.clone()])]);
        let layer = caution::dock_panel().kids([strip.clone()]).dock(Dock::Fill);
        let root = caution::dock_panel().kids([layer.clone()]);
        let look = o.look.clone();
        let bg = o.bg.clone();
        let w = Self(Rc::new(WindowData {
            session: session.clone(),
            fg: o.fg,
            bg: o.bg,
            fonts,
            ink: RefCell::new(String::new()),
            size: Cell::new(size),
            look: RefCell::new(String::new()),
            on_empty: o.on_empty,
            on_change: o.on_change,
            tabs: RefCell::new(Vec::new()),
            active: Cell::new(0),
            root,
            layer,
            strip,
            heading,
            bar,
            row,
            centred: RefCell::new(Vec::new()),
        }));
        let weak = Rc::downgrade(&w.0);
        session.on_resize(move |_, _| {
            if let Some(d) = weak.upgrade() {
                Window(d).place_titles();
            }
        });
        session.set_theme([("bg", bg)]);
        w.set_look(&look);
        w
    }

    pub fn node(&self) -> Node {
        self.0.root.clone()
    }

    pub fn tabs(&self) -> Vec<Rc<Tab>> {
        self.0.tabs.borrow().clone()
    }

    pub fn active(&self) -> Option<Rc<Tab>> {
        self.0.tabs.borrow().get(self.0.active.get()).cloned()
    }

    pub fn open(&self, options: Options) -> Rc<Tab> {
        let grid_node = caution::term_grid()
            .font_size(self.0.size.get())
            .term_colors(&self.0.fg, &self.0.bg)
            .set_prop("pad", 6.0)
            .dock(Dock::Fill);
        if self.0.fonts {
            grid_node.font(FAMILY);
        }
        let mut frame = String::with_capacity(7);
        frame.push_str(&self.0.bg);
        let t = Rc::new(Tab {
            session: self.0.session.clone(),
            owner: Rc::downgrade(&self.0),
            grid: grid_node.clone(),
            options,
            state: RefCell::new(TabState {
                pty: None,
                grid: Grid::new(&self.0.fg, &self.0.bg),
                selection: Selection::default(),
                title: String::new(),
                frame,
                input: String::with_capacity(32),
                bytes: Vec::with_capacity(4096),
                cols: 0,
                rows: 0,
                restarting: false,
                generation: 0,
                pending: Arc::new(AtomicBool::new(false)),
            }),
        });
        let weak = Rc::downgrade(&t);
        grid_node.on_grid_size(move |c, r| {
            if let Some(t) = weak.upgrade() {
                t.resize(c, r);
            }
        });
        let weak = Rc::downgrade(&t);
        grid_node.on_term_input(move |i| {
            if let Some(t) = weak.upgrade() {
                t.input(i);
            }
        });
        let weak = Rc::downgrade(&t);
        grid_node.on_term_mouse(move |m| {
            if let Some(t) = weak.upgrade() {
                t.mouse(m);
            }
        });
        self.0.tabs.borrow_mut().push(t.clone());
        let index = self.0.tabs.borrow().len() as isize - 1;
        self.select(index);
        t
    }

    pub fn select(&self, i: isize) {
        let tabs = self.tabs();
        if tabs.is_empty() {
            return;
        }
        let n = i.rem_euclid(tabs.len() as isize) as usize;
        if let Some(old) = self.active() {
            if !Rc::ptr_eq(&old, &tabs[n]) && old.grid.parent().is_some() {
                old.grid.remove();
            }
        }
        self.0.active.set(n);
        let t = &tabs[n];
        if t.grid.parent().is_none() {
            self.0.layer.add(&t.grid);
        }
        t.grid.focus();
        self.apply_frame(t);
        self.0.session.set_title(t.title());
        self.draw_tabs();
    }

    pub fn step(&self, d: isize) {
        self.select(self.0.active.get() as isize + d);
    }

    pub fn close(&self, t: &Rc<Tab>) {
        if t.state.borrow().pty.is_some() {
            t.hangup();
        } else {
            self.exited(t);
        }
    }

    fn exited(&self, t: &Rc<Tab>) {
        let idx = self
            .0
            .tabs
            .borrow()
            .iter()
            .position(|x| Rc::ptr_eq(x, t));
        let Some(i) = idx else {
            return;
        };
        t.grid.remove();
        self.0.tabs.borrow_mut().remove(i);
        let empty = self.0.tabs.borrow().is_empty();
        if empty {
            self.draw_tabs();
            if let Some(f) = &self.0.on_empty {
                f();
            }
            return;
        }
        let active = self.0.active.get();
        if active >= i && active > 0 {
            self.0.active.set(active - 1);
        }
        self.select(self.0.active.get() as isize);
    }

    fn apply_frame(&self, t: &Tab) {
        let frame = t.frame();
        self.0.strip.bg(&frame);
        self.0.row.bg(&frame);
        self.0.session.set_theme([("bg", frame)]);
    }

    fn frame_changed(&self, t: &Tab) {
        if !self
            .active()
            .is_some_and(|a| a.grid == t.grid)
        {
            return;
        }
        self.apply_frame(t);
        if self.tab_ink() != *self.0.ink.borrow() {
            self.draw_tabs();
        }
    }

    fn title_changed(&self, t: &Tab) {
        if self.active().is_some_and(|a| a.grid == t.grid) {
            self.0.session.set_title(t.title());
        }
        self.draw_tabs();
    }

    fn draw_tabs(&self) {
        self.0.bar.clear();
        let ink = self.tab_ink();
        *self.0.ink.borrow_mut() = ink.clone();
        self.0.centred.borrow_mut().clear();

        if let Some(t) = self.active() {
            let title = t.title();
            self.0.heading.set_text(&title).color(format!("{ink}d9"));
            self.centre(self.0.heading.clone(), &title, 13.0, 84.0, 84.0, false);
        } else {
            self.0.heading.set_text("");
        }

        let tabs = self.tabs();
        let active = self.0.active.get();
        if tabs.len() > 1 {
            if self.0.row.parent().is_none() {
                self.0.layer.insert(1, &self.0.row);
            }
            for (i, t) in tabs.iter().enumerate() {
                if i > 0 {
                    self.0
                        .bar
                        .add(self.separator(&ink, i - 1 != active && i != active));
                }
                self.0.bar.add(self.tab_node(&ink, i, active, t));
            }
        } else if self.0.row.parent().is_some() {
            self.0.row.remove();
        }
        self.place_titles();
        if let Some(f) = &self.0.on_change {
            f();
        }
    }

    fn centre(&self, label: Node, text: &str, size: f64, left: f64, right: f64, is_tab: bool) {
        let (text_w, _) = self.0.session.measure_text(
            text,
            size,
            &TextOpts {
                weight: 600,
                ..Default::default()
            },
        );
        self.0.centred.borrow_mut().push(Centred {
            label,
            text_w,
            left,
            right,
            is_tab,
        });
    }

    fn place_titles(&self) {
        let (vw, _) = self.0.session.viewport();
        let n = self.0.tabs.borrow().len().max(1) as f64;
        let tab_w = (vw - 2.0 * 8.0 - 2.0 * 2.0 - (n - 1.0) * SEP_W) / n;
        for c in self.0.centred.borrow().iter() {
            let pw = if c.is_tab { tab_w } else { vw };
            if vw > 0.0 && c.text_w <= pw - 2.0 * c.left {
                c.label.anchor(A {
                    left: Some((pw - c.text_w) / 2.0),
                    center_y: Some(0.0),
                    ..A::default()
                });
            } else {
                c.label.anchor(A {
                    left: Some(c.left),
                    right: Some(c.right),
                    center_y: Some(0.0),
                    ..A::default()
                });
            }
        }
    }

    fn separator(&self, ink: &str, visible: bool) -> Node {
        let line = caution::panel().w(1.0).h(14.0).anchor(A {
            center_x: Some(0.0),
            center_y: Some(0.0),
            ..A::default()
        });
        if visible {
            line.bg(format!("{ink}26"));
        }
        caution::panel().h(24.0).fixed(SEP_W).kids([line])
    }

    fn tab_node(&self, ink: &str, i: usize, active: usize, t: &Rc<Tab>) -> Node {
        let weak = Rc::downgrade(&self.0);
        let hit = caution::glass().anchor(A::FILL).on_click(move || {
            if let Some(w) = weak.upgrade() {
                Window(w).select(i as isize);
            }
        });
        let text = tab_label(&t.title());
        let title = caution::label(&text).font_size(12.0);
        self.centre(title.clone(), &text, 12.0, 28.0, 12.0, true);
        let x = caution::label("×")
            .font_size(14.0)
            .color(format!("{ink}80"))
            .anchor(A {
                center_x: Some(0.0),
                center_y: Some(-1.0),
                ..A::default()
            });
        let weak = Rc::downgrade(&self.0);
        let tab_ref = Rc::downgrade(t);
        let closer = caution::panel()
            .w(16.0)
            .h(16.0)
            .radius(4.0)
            .clips()
            .anchor(A {
                left: Some(6.0),
                center_y: Some(0.0),
                ..A::default()
            })
            .kids([
                x.clone(),
                caution::glass()
                    .anchor(A::FILL)
                    .hover_fill(format!("{ink}24"))
                    .tip("Close Tab")
                    .on_click(move || {
                        if let (Some(w), Some(t)) = (weak.upgrade(), tab_ref.upgrade()) {
                            Window(w).close(&t);
                        }
                    }),
            ]);
        let tab = caution::panel().h(24.0).radius(6.0).clips().fill(1.0);
        if i == active {
            tab.bg(format!("{ink}2e"))
                .border(format!("{ink}14"), 1.0)
                .shadow(3.0, 0.0, 1.0, "#00000040");
            title.color(ink).weight(600);
        } else {
            hit.hover_fill(format!("{ink}0f"));
            title.color(format!("{ink}8c")).weight(600);
            x.color(format!("{ink}59"));
        }
        tab.kids([hit, title, closer])
    }

    fn tab_ink(&self) -> String {
        if let Some(t) = self.active() {
            let c = t.frame_rgb();
            let r = ((c >> 16) & 0xff) * 0x101;
            let g = ((c >> 8) & 0xff) * 0x101;
            let b = (c & 0xff) * 0x101;
            if 299 * r + 587 * g + 114 * b > 1000 * 0x8000 {
                return "#000000".into();
            }
        }
        self.0.fg.clone()
    }

    pub fn font_size(&self) -> f64 {
        self.0.size.get()
    }

    pub fn set_font_size(&self, n: f64) {
        let n = crate::clamp_font_size(n);
        self.0.size.set(n);
        for t in self.tabs() {
            t.grid.font_size(n);
        }
    }

    pub fn look(&self) -> String {
        self.0.look.borrow().clone()
    }

    pub fn set_look(&self, name: &str) {
        let look = &looks::EFFECTS[looks::look_index(name)];
        *self.0.look.borrow_mut() = look.name.into();
        if look.frag.is_empty() {
            self.0.layer.clear_effect();
        } else {
            self.0.layer.effect(caution::FX {
                frag: look.frag.into(),
                animate: look.animate,
                ..Default::default()
            });
        }
    }
}

fn tab_label(s: &str) -> String {
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(23).collect();
    if chars.next().is_some() && chars.next().is_some() {
        format!("{prefix}…")
    } else {
        s.to_string()
    }
}

impl Tab {
    pub fn argv(&self) -> &[String] {
        &self.options.argv
    }

    pub fn grid_node(&self) -> Node {
        self.grid.clone()
    }

    pub fn title(&self) -> String {
        let s = self.state.borrow();
        if !s.title.is_empty() {
            s.title.clone()
        } else {
            self.options
                .argv
                .first()
                .and_then(|s| std::path::Path::new(s).file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        }
    }

    pub fn frame(&self) -> String {
        self.state.borrow().frame.clone()
    }

    fn frame_rgb(&self) -> u32 {
        self.state.borrow().grid.frame()
    }

    pub fn scrollback_len(&self) -> usize {
        self.state
            .borrow()
            .pty
            .as_ref()
            .map(|p| {
                let e = p.emulator.lock().unwrap();
                if e.screen().alternate_screen() {
                    0
                } else {
                    e.screen().scrollback_len()
                }
            })
            .unwrap_or(0)
    }

    pub fn hangup(&self) {
        if let Some(p) = &mut self.state.borrow_mut().pty {
            let _ = p.hangup();
        }
    }

    pub fn restart(&self) {
        let mut s = self.state.borrow_mut();
        let TabState {
            pty, restarting, ..
        } = &mut *s;
        if let Some(p) = pty {
            *restarting = true;
            let _ = p.hangup();
        }
    }

    fn resize(self: &Rc<Self>, c: i32, r: i32) {
        if c < 1 || r < 1 {
            return;
        }
        let (c, r) = (c.min(65535) as u16, r.min(65535) as u16);
        let running = {
            let mut s = self.state.borrow_mut();
            s.cols = c;
            s.rows = r;
            if let Some(p) = &mut s.pty {
                let _ = p.resize(c, r);
                true
            } else {
                false
            }
        };
        if running {
            self.render();
        } else {
            self.launch();
        }
    }

    fn launch(self: &Rc<Self>) {
        let (cols, rows, generation, pending) = {
            let mut s = self.state.borrow_mut();
            s.generation += 1;
            s.pending.store(false, Ordering::SeqCst);
            (s.cols.max(1), s.rows.max(1), s.generation, s.pending.clone())
        };
        let (tx, rx) = mpsc::sync_channel::<()>(1);
        let finished = Arc::new(AtomicBool::new(false));
        let flag = finished.clone();
        let wake = Arc::new(move |end: bool| {
            if end {
                flag.store(true, Ordering::SeqCst);
            }
            let _ = tx.try_send(());
        });
        let pty = match crate::Term::spawn_with_wakeup(&self.options, cols, rows, wake) {
            Ok(p) => p,
            Err(e) => {
                let prog = self
                    .options
                    .argv
                    .first()
                    .map(String::as_str)
                    .unwrap_or("");
                self.grid.set_term_lines([(
                    0,
                    vec![TermRun {
                        text: format!("could not start {prog}: {e}"),
                        ..Default::default()
                    }],
                )]);
                return;
            }
        };
        let hangup = pty.hangup_handle();
        self.state.borrow_mut().pty = Some(pty);

        let pinned = self.session.pin(Rc::downgrade(self));
        let done = self.session.done();
        std::thread::spawn(move || {
            loop {
                if done.is_done() {
                    hangup();
                    return;
                }
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(()) => {}
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                let deadline = Instant::now() + RENDER_MAX;
                pace_batch(&rx, deadline, RENDER_QUIET);
                if !pending.swap(true, Ordering::SeqCst) {
                    pinned.update(move |weak: &Weak<Tab>| {
                        if let Some(t) = weak.upgrade() {
                            t.on_paced(generation);
                        }
                    });
                }
            }
            if done.is_done() {
                hangup();
                return;
            }
            if finished.load(Ordering::SeqCst) {
                pinned.update(move |weak: &Weak<Tab>| {
                    if let Some(t) = weak.upgrade() {
                        t.on_exit(generation);
                    }
                });
            }
        });
        self.render();
    }

    fn on_paced(&self, generation: u64) {
        {
            let s = self.state.borrow();
            if s.generation != generation {
                return;
            }
            s.pending.store(false, Ordering::SeqCst);
        }
        self.render();
    }

    fn on_exit(self: &Rc<Self>, generation: u64) {
        if self.state.borrow().generation != generation {
            return;
        }
        self.render();
        let restart = {
            let mut s = self.state.borrow_mut();
            if s.generation != generation {
                return;
            }
            if let Some(mut p) = s.pty.take() {
                let _ = p.wait();
            }
            let again = s.restarting;
            s.restarting = false;
            if again {
                s.selection.clear();
                s.grid.forget(None);
            }
            again
        };
        if restart {
            self.launch();
        } else if let Some(w) = self.owner.upgrade() {
            Window(w).exited(self);
        }
    }

    pub fn clear_scrollback(&self) {
        let mut s = self.state.borrow_mut();
        s.selection.clear();
        if let Some(p) = &s.pty {
            let mut e = p.emulator.lock().unwrap();
            e.clear_scrollback();
            e.scroll(-isize::MAX);
            e.invalidate();
        }
        drop(s);
        self.render();
    }

    pub fn selected_text(&self) -> String {
        let s = self.state.borrow();
        if let Some(p) = &s.pty {
            s.selection.selected_text(&mut p.emulator.lock().unwrap())
        } else {
            String::new()
        }
    }

    pub fn has_selection(&self) -> bool {
        self.state.borrow().selection.on
    }

    pub fn copy_selection(&self) -> bool {
        let text = self.selected_text();
        if text.is_empty() {
            false
        } else {
            self.session.write_clipboard(text);
            true
        }
    }

    pub fn paste_clipboard(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.session.read_clipboard(move |s: String| {
            if let Some(t) = weak.upgrade() {
                t.paste(&s);
            }
        });
    }

    pub fn paste(&self, text: &str) {
        let mut s = self.state.borrow_mut();
        let TabState { pty, bytes, .. } = &mut *s;
        if let Some(p) = pty {
            p.emulator.lock().unwrap().paste(text, bytes);
            if !bytes.is_empty() {
                let _ = p.write(bytes);
            }
        }
    }

    fn input(&self, i: &caution::TermInput) {
        let mut s = self.state.borrow_mut();
        let TabState {
            pty,
            selection,
            input,
            bytes,
            ..
        } = &mut *s;
        let Some(p) = pty else {
            return;
        };
        let mut e = p.emulator.lock().unwrap();
        if i.shift && !i.ctrl && !i.alt && !e.screen().alternate_screen() {
            let page = e.screen().size().0.get().saturating_sub(1).max(1) as isize;
            let d = match i.key.as_str() {
                "PageUp" => Some(page),
                "PageDown" => Some(-page),
                "Home" => Some(isize::MAX),
                "End" => Some(-isize::MAX),
                _ => None,
            };
            if let Some(d) = d {
                let before = e.screen().scrollback();
                e.scroll(d);
                let changed = e.screen().scrollback() != before;
                drop(e);
                drop(s);
                if changed {
                    self.render();
                }
                return;
            }
        }
        let need_render = e.screen().scrollback() > 0 || selection.on;
        if need_render {
            selection.clear();
            e.scroll(-isize::MAX);
        }
        if i.paste {
            e.paste(&i.text, bytes);
            drop(e);
            if !bytes.is_empty() {
                let _ = p.write(bytes);
            }
        } else {
            keys::encode_key(
                &keys::Input {
                    key: &i.key,
                    text: &i.text,
                    shift: i.shift,
                    ctrl: i.ctrl,
                    alt: i.alt,
                },
                e.screen().application_cursor(),
                input,
            );
            drop(e);
            if !input.is_empty() {
                let _ = p.write(input.as_bytes());
            }
        }
        drop(s);
        if need_render {
            self.render();
        }
    }

    fn mouse(&self, m: &caution::TermMouse) {
        let kind = match m.kind {
            caution::MouseKind::Press => mouse::Kind::Press,
            caution::MouseKind::Release => mouse::Kind::Release,
            caution::MouseKind::Drag => mouse::Kind::Drag,
            caution::MouseKind::Wheel => mouse::Kind::Wheel,
            _ => mouse::Kind::Motion,
        };
        let mut s = self.state.borrow_mut();
        let TabState {
            pty,
            selection,
            input,
            bytes,
            ..
        } = &mut *s;
        let Some(p) = pty else {
            return;
        };
        let mut e = p.emulator.lock().unwrap();
        if mouse::encode(
            e.screen(),
            mouse::Mouse {
                kind,
                x: m.x,
                y: m.y,
                button: m.button,
                dy: m.dy,
                shift: m.shift,
                ctrl: m.ctrl,
            },
            bytes,
        ) {
            let need_render = kind == mouse::Kind::Press && selection.on;
            if need_render {
                selection.clear();
            }
            drop(e);
            if !bytes.is_empty() {
                let _ = p.write(bytes);
            }
            drop(s);
            if need_render {
                self.render();
            }
            return;
        }
        if kind == mouse::Kind::Wheel {
            if e.screen().alternate_screen() {
                let need_render = selection.on;
                if need_render {
                    selection.clear();
                }
                keys::encode_key(
                    &keys::Input {
                        key: if m.dy < 0 { "Up" } else { "Down" },
                        ..Default::default()
                    },
                    e.screen().application_cursor(),
                    input,
                );
                drop(e);
                for _ in 0..m.dy.unsigned_abs().min(10) {
                    let _ = p.write(input.as_bytes());
                }
                drop(s);
                if need_render {
                    self.render();
                }
                return;
            }
            let before = e.screen().scrollback();
            e.scroll(-(m.dy as isize));
            let changed = e.screen().scrollback() != before;
            drop(e);
            drop(s);
            if changed {
                self.render();
            }
            return;
        }
        if m.button != 1 {
            return;
        }
        let width = e.screen().size().1.get();
        let pos = Pos {
            row: e.top() + m.y.max(0) as usize,
            col: (m.x.max(0) as u16).min(width.saturating_sub(1)),
        };
        match kind {
            mouse::Kind::Press => {
                selection.press(pos, m.count);
                if m.count > 1 {
                    extend_selection(selection, &mut e);
                }
            }
            mouse::Kind::Drag => {
                if !selection.is_dragging() {
                    return;
                }
                selection.drag(pos);
                extend_selection(selection, &mut e);
            }
            mouse::Kind::Release => selection.release(),
            _ => return,
        }
        drop(e);
        drop(s);
        self.render();
    }

    pub fn render(&self) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let mut state = self.state.borrow_mut();
        let TabState {
            pty,
            grid,
            selection,
            title,
            frame,
            ..
        } = &mut *state;
        let Some(p) = pty else {
            return;
        };
        let mut e = p.emulator.lock().unwrap();
        grid.render(&mut e, selection);

        let frame_changed = grid.frame_changed();
        if frame_changed {
            frame.clear();
            grid::write_hex(grid.frame(), frame);
            self.grid.term_colors(&owner.fg, frame.as_str());
        }

        if grid.changed().len() > 0 || !grid.removed().is_empty() {
            let lines = grid
                .changed()
                .map(|(y, runs)| {
                    let out: Vec<TermRun> = runs
                        .iter()
                        .map(|r| TermRun {
                            x: r.x as i32,
                            text: r.text.clone(),
                            fg: r.fg.map(grid::hex).unwrap_or_default(),
                            bg: r.bg.map(grid::hex).unwrap_or_default(),
                            bold: r.bold,
                            italic: r.italic,
                            under: r.under,
                            ..Default::default()
                        })
                        .collect();
                    (y as i32, out)
                })
                .chain(grid.removed().iter().map(|&y| (y as i32, Vec::new())));
            self.grid.set_term_lines(lines);
        }

        if grid.cursor_changed() {
            let c = grid.cursor();
            self.grid.set_term_cursor(TermCursor {
                x: c.x as i32,
                y: c.y as i32,
                visible: c.visible,
                blink: c.blink,
                shape: Some(match c.shape {
                    grid::Shape::Bar => CursorShape::Bar,
                    grid::Shape::Underline => CursorShape::Underline,
                    grid::Shape::Block => CursorShape::Block,
                }),
                ch: c.ch.clone(),
                fg: grid::hex(c.fg),
                bg: grid::hex(c.bg),
                ..Default::default()
            });
        }

        let title_changed = *title != e.events().title;
        if title_changed {
            title.clear();
            title.push_str(&e.events().title);
        }
        let clipboard = e.events_mut().clipboard.take();
        drop(e);
        drop(state);

        if let Some(text) = clipboard {
            self.session.write_clipboard(text);
        }
        if frame_changed {
            Window(owner.clone()).frame_changed(self);
        }
        if title_changed {
            Window(owner).title_changed(self);
        }
    }
}

fn extend_selection(sel: &mut Selection, e: &mut Emulator) {
    let top = e.top();
    let (h, w) = e.screen().size();
    let (a, b) = sel.bounds();
    if a.row >= top && b.row < top + h.get() as usize {
        sel.extend(w.get(), |p| {
            p.row
                .checked_sub(top)
                .and_then(|y| u16::try_from(y).ok())
                .and_then(|y| e.screen().cell(y, p.col))
        });
        return;
    }
    // Anchor or head scrolled off-screen: extend endpoints over absolute history.
    e.with_absolute_screen(|s, base| {
        let height = s.size().0.get() as usize;
        let width = s.size().1.get();
        let (ca, cb) = sel.bounds();
        if (ca.row >= base && ca.row < base + height)
            || (cb.row >= base && cb.row < base + height)
        {
            sel.extend(width, |p| {
                p.row
                    .checked_sub(base)
                    .and_then(|y| u16::try_from(y).ok())
                    .and_then(|y| s.cell(y, p.col))
            });
        }
    });
}

pub fn view_menu(w: &Window, changed: impl Fn() + 'static) -> Menu {
    let changed = Rc::new(changed);
    let mut items = Vec::new();
    for (title, key, delta) in [
        ("Bigger", "cmd+=", 1.0),
        ("Smaller", "cmd+-", -1.0),
        ("Actual Size", "cmd+0", 0.0),
    ] {
        let w = w.clone();
        let done = changed.clone();
        items.push(
            MenuItem::new(title, move || {
                w.set_font_size(if delta == 0.0 {
                    DEFAULT_FONT_SIZE
                } else {
                    w.font_size() + delta
                });
                done();
            })
            .key(key),
        );
    }
    items.push(MenuItem::sep());
    let current = looks::look_index(&w.look());
    let mut look_items = Vec::with_capacity(looks::EFFECTS.len());
    for (i, look) in looks::EFFECTS.iter().enumerate() {
        let w = w.clone();
        let done = changed.clone();
        let name = look.name;
        look_items.push(MenuItem::new(
            format!("{}{name}", if i == current { "✓  " } else { "    " }),
            move || {
                w.set_look(name);
                done();
            },
        ));
    }
    items.push(MenuItem::submenu("Look", look_items));
    for (title, key, d) in [
        ("Next Look", "cmd+]", 1isize),
        ("Previous Look", "cmd+[", -1),
    ] {
        let w = w.clone();
        let done = changed.clone();
        items.push(
            MenuItem::new(title, move || {
                let n = looks::EFFECTS.len() as isize;
                let next = (looks::look_index(&w.look()) as isize + d).rem_euclid(n) as usize;
                w.set_look(looks::EFFECTS[next].name);
                done();
            })
            .key(key),
        );
    }
    Menu::new("View", items)
}

/// Port of `launch.go` `PrepareBundle`: when launched inside a macOS `.app`
/// bundle, adopts the login shell's `PATH` and returns the user's home directory.
pub fn prepare_bundle() -> String {
    if !caution::native::in_bundle() {
        return String::new();
    }
    adopt_login_path();
    std::env::var("HOME").unwrap_or_default()
}

fn pace_batch(rx: &mpsc::Receiver<()>, deadline: Instant, quiet: Duration) {
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        match rx.recv_timeout(quiet.min(rem)) {
            Ok(()) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn adopt_login_path() {
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/zsh".into());
    let Ok(out) = std::process::Command::new(shell)
        .args(["-ilc", r#"printf '\n__PATH__%s__PATH__' "$PATH""#])
        .output()
    else {
        return;
    };
    let s = String::from_utf8_lossy(&out.stdout);
    if let (Some(i), Some(j)) = (s.find("__PATH__"), s.rfind("__PATH__")) {
        if j > i {
            std::env::set_var("PATH", &s[i + "__PATH__".len()..j]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pace_batch_coalesces_burst_and_caps_at_deadline() {
        let (tx, rx) = mpsc::sync_channel::<()>(1);
        // Burst of 3 chunks separated by < quiet should coalesce into one batch.
        let producer = std::thread::spawn(move || {
            for _ in 0..3 {
                let _ = tx.send(());
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        rx.recv().unwrap();
        let deadline = Instant::now() + Duration::from_millis(200);
        pace_batch(&rx, deadline, Duration::from_millis(40));
        producer.join().unwrap();
        // All 3 notifications were drained in a single batch.
        assert!(rx.try_recv().is_err());

        // Continuous notifications must not exceed the deadline.
        let (tx, rx) = mpsc::sync_channel::<()>(1);
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let flood = std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                let _ = tx.try_send(());
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        rx.recv().unwrap();
        let t0 = Instant::now();
        pace_batch(&rx, t0 + Duration::from_millis(20), Duration::from_millis(100));
        assert!(t0.elapsed() < Duration::from_millis(100));
        stop.store(true, Ordering::Relaxed);
        flood.join().unwrap();
    }
}
