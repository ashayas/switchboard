//! Bridges `caution-proto::UiSession` (`CautionWidgets` + font barriers + platform hooks),
//! `caution-ui::Ui`, `caution-gpu::{WgpuDevice, Renderer}`, `audio::Store`, `CookieJar`,
//! `filedrop`, and `macos::*` AppKit shims into [`crate::Transport`].

use crate::{
    audio,
    cookies::CookieJar,
    filedrop,
    frameloop::{DrawResult, GpuFrameLoop},
    input::{self, Input},
    platform, Error, Frame, Options, Transport, Wake,
};
use caution_gpu::{Device, DeviceOptions, Renderer, WgpuDevice};
pub use caution_proto::FetchFn;
use caution_proto::{
    menubar_spec,
    session::{Config as ProtoConfig, System},
    transport::{Transport as ProtoTransport, WakeFn},
    DropFile, Hooks, MenuSpec, ReplyFn, StatusSpec, UiSession,
};
use caution_text::{Registry, Shaper};
use caution_ui::{theme, IdCallback, MeasureFn, Ui, T};
use caution_wire::{ClientRequest, Request, Window as WindowCmd, REPLY_UNSUPPORTED};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    collections::VecDeque,
    io,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use winit::{
    event::MouseButton,
    keyboard::ModifiersState,
    window::{CursorIcon, Window},
};

/// Shared slot for installing a wake callback on a [`BlockingConnTransport`] once the event loop
/// or headless shot loop is ready.
pub type WakeSlot = Arc<Mutex<Option<WakeFn>>>;

struct ConnInbox {
    queue: VecDeque<Vec<u8>>,
    closed: bool,
    wake: Option<WakeFn>,
}

/// Adapts blocking message `read` / `write` / `close` callbacks (e.g. `caution::mem_pair()`) into
/// a nonblocking [`caution_proto::Transport`] backed by a background reader thread.
pub struct BlockingConnTransport {
    inbox: Arc<Mutex<ConnInbox>>,
    write: Mutex<Box<dyn FnMut(&[u8]) -> io::Result<()> + Send>>,
    close: Arc<dyn Fn() + Send + Sync>,
    closed: AtomicBool,
}

impl BlockingConnTransport {
    pub fn spawn(
        mut read: impl FnMut() -> io::Result<Vec<u8>> + Send + 'static,
        write: impl FnMut(&[u8]) -> io::Result<()> + Send + 'static,
        close: impl Fn() + Send + Sync + 'static,
    ) -> (Self, WakeSlot) {
        let inbox = Arc::new(Mutex::new(ConnInbox {
            queue: VecDeque::new(),
            closed: false,
            wake: None,
        }));
        let wake_slot: WakeSlot = Arc::new(Mutex::new(None));
        let reader_inbox = inbox.clone();
        let reader_wake = wake_slot.clone();
        thread::spawn(move || loop {
            match read() {
                Ok(msg) => {
                    let wake = {
                        let mut q = reader_inbox.lock().unwrap();
                        q.queue.push_back(msg);
                        q.wake
                            .clone()
                            .or_else(|| reader_wake.lock().unwrap().clone())
                    };
                    if let Some(w) = wake {
                        w();
                    }
                }
                Err(_) => {
                    let wake = {
                        let mut q = reader_inbox.lock().unwrap();
                        q.closed = true;
                        q.wake
                            .clone()
                            .or_else(|| reader_wake.lock().unwrap().clone())
                    };
                    if let Some(w) = wake {
                        w();
                    }
                    break;
                }
            }
        });
        let transport = Self {
            inbox,
            write: Mutex::new(Box::new(write)),
            close: Arc::new(close),
            closed: AtomicBool::new(false),
        };
        (transport, wake_slot)
    }
}

/// Installs a wake callback into `slot` and triggers it immediately if needed.
pub(crate) fn install_wake(slot: &WakeSlot, wake: WakeFn) {
    *slot.lock().unwrap() = Some(wake.clone());
    wake();
}

impl ProtoTransport for BlockingConnTransport {
    fn receive(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut q = self.inbox.lock().unwrap();
        if let Some(msg) = q.queue.pop_front() {
            return Ok(Some(msg));
        }
        if q.closed {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(None)
    }

    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        (self.write.lock().unwrap())(data)
    }

    fn close(&mut self) -> io::Result<()> {
        if !self.closed.swap(true, Ordering::AcqRel) {
            (self.close)();
            let mut q = self.inbox.lock().unwrap();
            q.closed = true;
        }
        Ok(())
    }
}

impl Drop for BlockingConnTransport {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

/// Builds a `caution_ui::MeasureFn` backed by `caution_text::Shaper` sharing `fonts` with the GPU
/// renderer. Reads the live DPR atomically so measurement tracks display scale changes.
pub fn make_measure(fonts: Registry, dpr: Arc<AtomicU32>) -> MeasureFn {
    let shaper = Arc::new(Mutex::new(Shaper::new(fonts)));
    Arc::new(move |font, text| {
        let scale = f32::from_bits(dpr.load(Ordering::Relaxed)).max(1.0);
        shaper.lock().unwrap().shape(font, scale, text)
    })
}

pub fn current_system() -> System {
    System {
        reduced_motion: platform::reduced_motion(),
        color_scheme: if platform::system_dark() {
            "dark".into()
        } else {
            "light".into()
        },
    }
}

#[derive(Default)]
pub(crate) struct HookQueues {
    pub preload_images: Rc<RefCell<Vec<String>>>,
    pub events: Rc<RefCell<Vec<(i64, String, Value)>>>,
    pub title: Rc<RefCell<Option<String>>>,
    pub windows: Rc<RefCell<Vec<WindowCmd>>>,
    pub requests: Rc<RefCell<Vec<(ClientRequest, ReplyFn)>>>,
    pub native_menu: Rc<RefCell<Option<Vec<MenuSpec>>>>,
    pub native_status: Rc<RefCell<Option<Option<StatusSpec>>>>,
    pub paste_images: Rc<RefCell<Vec<(Vec<u8>, f64, f64)>>>,
}

/// Builds a wired `UiSession` + `HookQueues` sharing `fonts` with the GPU renderer.
pub(crate) fn build_ui_session(
    opts: &Options,
    fonts: Registry,
    dpr: Arc<AtomicU32>,
    wake: Option<WakeFn>,
    fetch: Option<FetchFn>,
    sounds: audio::Store,
    cookies: Arc<CookieJar>,
    initial_viewport: Option<(i32, i32)>,
    initial_dpr: f32,
) -> (UiSession, HookQueues) {
    let queues = HookQueues::default();
    let mut ui = Ui::new();
    ui.measure = Some(make_measure(fonts.clone(), dpr));
    ui.save_file = Some(Box::new(|name, data| {
        if let Err(e) = platform::save_to_downloads(name, data) {
            eprintln!("caution: save {name}: {e}");
        }
    }));
    ui.read_clipboard = Some(Box::new(platform::clipboard_text));
    ui.write_clipboard = Some(Box::new(platform::set_clipboard_text));
    #[cfg(target_os = "macos")]
    {
        let paste_q = queues.paste_images.clone();
        ui.paste_image = Some(Box::new(move |x, y| {
            let Some(png) = crate::macos::clipboard_png() else {
                return false;
            };
            paste_q.borrow_mut().push((png, x as f64, y as f64));
            true
        }));
    }

    let in_window_menu = opts.in_window_menu || !cfg!(target_os = "macos");
    let menu_auto_hide = opts.menu_auto_hide || (cfg!(target_os = "linux") && !opts.in_window_menu);
    let menu_events = queues.events.clone();
    let native_menu_q = queues.native_menu.clone();
    let native_status_q = queues.native_status.clone();
    let window_q = queues.windows.clone();
    let title_q = queues.title.clone();
    let preload_q = queues.preload_images.clone();
    let req_q = queues.requests.clone();
    let sounds_preload = sounds.clone();
    let sounds_play = sounds.clone();
    let sounds_stop = sounds;
    let is_shot = !opts.shot.is_empty();

    let hooks = Hooks {
        title: opts.title.clone(),
        local: true,
        wake,
        on_mount: None,
        on_bundle: None,
        set_menu: Some(Box::new(move |ui: &mut Ui, menus: Vec<MenuSpec>| {
            if in_window_menu {
                ui.menu_auto_hide = menu_auto_hide;
                let evs = menu_events.clone();
                let pick: IdCallback = Rc::new(move |_: &mut Ui, id: i32| {
                    evs.borrow_mut().push((0, "menu".into(), json!(id)));
                });
                ui.set_menubar(menubar_spec(&menus), pick);
            } else {
                *native_menu_q.borrow_mut() = Some(menus);
            }
        })),
        set_status: Some(Box::new(move |spec: Option<StatusSpec>| {
            *native_status_q.borrow_mut() = Some(spec);
        })),
        window: Some(Box::new(move |cmd: WindowCmd| {
            window_q.borrow_mut().push(cmd);
        })),
        set_title: Some(Box::new(move |t: &str| {
            *title_q.borrow_mut() = Some(t.to_string());
        })),
        preload: Some(Box::new(move |src: &str| {
            preload_q.borrow_mut().push(src.to_string());
        })),
        preload_sound: (!is_shot).then(|| {
            Box::new(move |src: &str| {
                sounds_preload.preload(src);
            }) as Box<dyn FnMut(&str)>
        }),
        play: (!is_shot).then(|| {
            Box::new(move |src: &str, looping: bool| {
                if looping {
                    sounds_play.loop_sound(src);
                } else {
                    sounds_play.play(src);
                }
            }) as Box<dyn FnMut(&str, bool)>
        }),
        stop: (!is_shot).then(|| {
            Box::new(move |src: &str| {
                if src.is_empty() {
                    sounds_stop.stop_all();
                } else {
                    sounds_stop.stop(src);
                }
            }) as Box<dyn FnMut(&str)>
        }),
        set_cookie: Some(Box::new(move |raw: &str| {
            let _ = cookies.set(raw);
        })),
        fonts: Some(fonts),
        fetch,
        request: Some(Box::new(move |req: ClientRequest, reply: ReplyFn| {
            req_q.borrow_mut().push((req, reply));
        })),
    };

    let config = ProtoConfig {
        url: "ws://caution/ws".into(),
        sid: String::new(),
        viewport: initial_viewport,
        bar_height: 0.0,
        dpr: initial_dpr,
        system: current_system(),
    };

    let session = UiSession::new(ui, config, hooks);
    (session, queues)
}

/// Device-generic session + `UiSession` (`CautionWidgets`) + retained GPU frame loop engine.
/// Works both with [`WgpuDevice`] in production and [`caution_gpu::gputest::Device`] in tests.
pub struct ClientEngine<D: Device> {
    pub ui_session: UiSession,
    pub gpu: GpuFrameLoop<D>,
    pub dpr: Arc<AtomicU32>,
    pub(crate) queues: HookQueues,
    last_view: (i32, i32),
    last_dpr: f32,
    last_pointer: (f32, f32),
}

/// Workaround until `caution_ui::TableView::apply_rows` / `caution_proto` `"rows"` invalidates
/// the widget (see `NEEDS.md`): damage any mounted `TableView`/`Tree` widgets when a new server
/// message (`last_seq` change) was applied so `op: "rows"` repaints instead of reusing the cached
/// empty display list.
pub(crate) fn invalidate_table_views(ui_session: &mut UiSession) {
    let ids: Vec<caution_ui::WidgetId> = ui_session
        .inflater
        .builder
        .by_id
        .values()
        .copied()
        .filter(|&w| ui_session.inflater.builder.ui.is::<caution_ui::tableview::TableView>(w))
        .collect();
    for w in ids {
        ui_session.inflater.builder.ui.invalidate_widget(w);
    }
}

impl<D: Device> ClientEngine<D> {
    pub fn new(
        connection: Box<dyn ProtoTransport>,
        mut renderer: Renderer<D>,
        opts: &Options,
        wake: Option<WakeFn>,
        fetch: Option<FetchFn>,
        sounds: audio::Store,
        cookies: Arc<CookieJar>,
        initial_viewport: Option<(i32, i32)>,
        initial_dpr: f32,
    ) -> Self {
        let fetch = fetch.or_else(|| opts.fetch.clone());
        let dpr = Arc::new(AtomicU32::new(initial_dpr.max(1.0).to_bits()));
        renderer.images.fetch = fetch.clone();
        renderer.images.on_load = wake.clone();
        let (mut ui_session, queues) = build_ui_session(
            opts,
            renderer.fonts.clone(),
            dpr.clone(),
            wake,
            fetch,
            sounds,
            cookies,
            initial_viewport,
            initial_dpr,
        );
        ui_session.attach(connection);
        Self {
            ui_session,
            gpu: GpuFrameLoop::new(renderer),
            dpr,
            queues,
            last_view: initial_viewport.unwrap_or((0, 0)),
            last_dpr: initial_dpr,
            last_pointer: (0.0, 0.0),
        }
    }

    pub fn ui(&self) -> &Ui {
        self.ui_session.ui()
    }

    pub fn ui_mut(&mut self) -> &mut Ui {
        self.ui_session.ui_mut()
    }

    pub fn take_title(&mut self) -> Option<String> {
        self.queues.title.borrow_mut().take()
    }

    /// Pumps images, protocol messages, font barriers, and queued hook/UI events.
    /// Returns `true` if a redraw is needed.
    pub fn pump(&mut self, now: Instant) -> bool {
        let mut dirty = self.drain_queued_events();
        dirty |= self.gpu.upload_images(self.ui_session.ui_mut());
        let seq_before = self.ui_session.session().last_seq;
        if let Ok(pumped) = self.ui_session.pump(now) {
            dirty |= pumped;
        }
        if self.ui_session.session().last_seq != seq_before {
            invalidate_table_views(&mut self.ui_session);
        }
        for src in self.queues.preload_images.borrow_mut().drain(..) {
            self.gpu.renderer.preload_image(&src);
        }
        dirty |= self.drain_queued_events();
        dirty
    }

    fn drain_queued_events(&mut self) -> bool {
        let mut any = false;
        let events: Vec<_> = self.queues.events.borrow_mut().drain(..).collect();
        for (id, ev, val) in events {
            let _ = self.ui_session.session_mut().event(id, &ev, val);
            any = true;
        }
        let pastes: Vec<_> = self.queues.paste_images.borrow_mut().drain(..).collect();
        for (png, x, y) in pastes {
            let files = [DropFile {
                name: "paste.png".into(),
                mime_type: "image/png".into(),
                data: png,
            }];
            let _ = self.ui_session.note_file_drop(&files, x, y);
            any = true;
        }
        any
    }

    pub fn input(&mut self, input: Input, now: Instant) {
        match input {
            Input::PointerMove(x, y) => {
                self.last_pointer = (x, y);
                self.ui_session.pointer_move(x, y, now);
            }
            Input::Button {
                button,
                down,
                x,
                y,
                modifiers,
            } => {
                let bk = input::mod_key(modifiers);
                match button {
                    MouseButton::Right => {
                        if down {
                            if !self.ui_session.button(3, true, x, y, &bk, now)
                                && !self.ui_session.right_down(x, y, now)
                            {
                                self.ui_session.context_click(x, y, now);
                            }
                        } else if !self.ui_session.button(3, false, x, y, &bk, now) {
                            self.ui_session.right_up(x, y, now);
                        }
                    }
                    MouseButton::Middle => {
                        self.ui_session.button(2, down, x, y, &bk, now);
                    }
                    MouseButton::Back => {
                        if down {
                            self.ui_session.aux_down(4, now);
                        }
                    }
                    MouseButton::Forward => {
                        if down {
                            self.ui_session.aux_down(5, now);
                        }
                    }
                    MouseButton::Other(n) if n == 4 || n == 5 => {
                        if down {
                            self.ui_session.aux_down(n as i32, now);
                        }
                    }
                    MouseButton::Left if modifiers.control_key() => {
                        if down && !self.ui_session.button(1, true, x, y, &bk, now) {
                            self.ui_session.context_click(x, y, now);
                        } else if !down {
                            self.ui_session.button(1, false, x, y, &bk, now);
                        }
                    }
                    MouseButton::Left => {
                        if down {
                            if modifiers.intersects(ModifiersState::SHIFT | ModifiersState::ALT)
                                && self.ui_session.button(1, true, x, y, &bk, now)
                            {
                                self.drain_queued_events();
                                return;
                            }
                            self.ui_session.pointer_down(x, y, now);
                        } else if !self.ui_session.button(1, false, x, y, &bk, now) {
                            self.ui_session.pointer_up(x, y, now);
                        }
                    }
                    _ => {}
                }
            }
            Input::Wheel { x, y, dx, dy } => self.ui_session.wheel(x, y, dx, dy, now),
            Input::Key {
                key,
                down,
                modifiers,
                ..
            } => {
                if down {
                    if let Some(k) = input::ui_key(&key, modifiers) {
                        self.ui_session.key_down(&k, now);
                    }
                }
            }
            Input::Text(s) => {
                for ch in s.chars() {
                    self.ui_session.char_input(ch, now);
                }
            }
            Input::ToggleMenubar => self.ui_session.ui_mut().toggle_menubar(),
            Input::Focus(focused) => {
                let _ = self.ui_session.note_focus(focused);
                if !focused {
                    self.ui_session.ui_mut().hide_menubar();
                }
            }
            Input::FileDrag(over) => {
                let _ = self.ui_session.note_file_drag(over);
            }
            Input::FileDrop(path) => {
                let cap = self.ui_session.session().file_cap;
                let files = filedrop::read_dropped_files(&[path], cap);
                if !files.is_empty() {
                    let _ = self.ui_session.note_file_drop(
                        &files,
                        self.last_pointer.0 as f64,
                        self.last_pointer.1 as f64,
                    );
                }
            }
            Input::Preedit(_, _) => {}
        }
        self.drain_queued_events();
    }

    pub fn draw(&mut self, frame: Frame, now: Instant) -> DrawResult {
        self.dpr.store(frame.dpr.to_bits(), Ordering::Relaxed);
        let view = (frame.view_w.round() as i32, frame.view_h.round() as i32);
        if (frame.dpr - self.last_dpr).abs() > f32::EPSILON {
            self.last_dpr = frame.dpr;
            self.ui_session.note_dpr(frame.dpr, now);
        }
        if view != self.last_view {
            self.last_view = view;
            self.ui_session.note_resize(view.0, view.1, now);
        }
        let built = self.ui_session.build_frame(frame.view_w, frame.view_h);
        let dl = self.gpu.pool.copy_from(built);
        self.ui_session.flush_events(now);
        self.drain_queued_events();
        let bg = theme::color(T::Bg);
        self.gpu.render_list(&dl, bg, frame)
    }

    pub fn partial_draw(&mut self, frame: Frame) -> bool {
        self.gpu.render_partial(frame)
    }

    pub fn present(&mut self) -> bool {
        self.gpu.present()
    }

    pub fn tick_in(&self, now: Instant) -> Option<Duration> {
        self.ui_session.next_wait(now)
    }

    pub fn note_tick(&mut self, now: Instant) {
        self.ui_session.note_tick();
        self.ui_session.flush_events(now);
        self.drain_queued_events();
    }

    pub fn system_changed(&mut self) {
        let _ = self.ui_session.note_system(current_system());
    }
}

fn map_cursor(name: &str) -> CursorIcon {
    match name {
        "pointer" => CursorIcon::Pointer,
        "text" => CursorIcon::Text,
        "col-resize" => CursorIcon::ColResize,
        "row-resize" => CursorIcon::RowResize,
        _ => CursorIcon::Default,
    }
}

/// Concrete [`crate::Transport`] wiring a `caution_proto::Transport` to `UiSession`
/// (`CautionWidgets`), `WgpuDevice` + `Renderer`, `audio::Store`, `CookieJar`, and native macOS
/// AppKit services (`Native` menus, `Status` bar item, `DockHider`, file dialogs, notifications).
pub struct SessionTransport {
    init: Option<PendingInit>,
    engine: Option<ClientEngine<WgpuDevice>>,
    window: Option<Arc<Window>>,
    wake: Option<Wake>,
    intercept_close: bool,
    quit_requested: bool,
    #[cfg(target_os = "macos")]
    native: Option<crate::macos::Native>,
    #[cfg(target_os = "macos")]
    status_item: Option<crate::macos::Status>,
    #[cfg(target_os = "macos")]
    dock_hider: Rc<RefCell<crate::macos::DockHider>>,
    #[cfg(target_os = "macos")]
    resign_observer: Option<crate::macos::Observers>,
}

struct PendingInit {
    connection: Box<dyn ProtoTransport>,
    wake_slot: Option<WakeSlot>,
    options: Options,
    device_options: DeviceOptions,
    fetch: Option<FetchFn>,
    cookies: Arc<CookieJar>,
}

impl SessionTransport {
    pub fn new(
        connection: Box<dyn ProtoTransport>,
        wake_slot: Option<WakeSlot>,
        options: Options,
        fetch: Option<FetchFn>,
    ) -> Self {
        let fetch = fetch.or_else(|| options.fetch.clone());
        let cookie_key = if options.app_id.is_empty() {
            options.title.as_str()
        } else {
            options.app_id.as_str()
        };
        let cookies = Arc::new(CookieJar::open(cookie_key));
        Self {
            init: Some(PendingInit {
                connection,
                wake_slot,
                options,
                device_options: DeviceOptions::default(),
                fetch,
                cookies,
            }),
            engine: None,
            window: None,
            wake: None,
            intercept_close: false,
            quit_requested: false,
            #[cfg(target_os = "macos")]
            native: None,
            #[cfg(target_os = "macos")]
            status_item: None,
            #[cfg(target_os = "macos")]
            dock_hider: Rc::new(RefCell::new(crate::macos::DockHider::new())),
            #[cfg(target_os = "macos")]
            resign_observer: None,
        }
    }

    fn process_host_queues(&mut self) {
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        if let (Some(title), Some(win)) = (engine.take_title(), &self.window) {
            win.set_title(&title);
        }

        #[cfg(target_os = "macos")]
        {
            if let Some(menus) = engine.queues.native_menu.borrow_mut().take() {
                if let Some(native) = &self.native {
                    native.install_menu_specs(&menus);
                }
            }
            if let Some(spec) = engine.queues.native_status.borrow_mut().take() {
                if let Some(native) = &self.native {
                    native.apply_status_spec(&mut self.status_item, spec.as_ref());
                }
            }
        }

        let windows: Vec<WindowCmd> = engine.queues.windows.borrow_mut().drain(..).collect();
        for cmd in windows {
            match cmd {
                WindowCmd::Hide => {
                    #[cfg(target_os = "macos")]
                    if let Some(win) = self.window.as_ref().and_then(|w| crate::macos::window(w)) {
                        crate::macos::order_out(&win);
                        self.dock_hider.borrow_mut().hide();
                    }
                    #[cfg(not(target_os = "macos"))]
                    if let Some(win) = &self.window {
                        win.set_visible(false);
                    }
                }
                WindowCmd::Show => {
                    #[cfg(target_os = "macos")]
                    if let Some(win) = self.window.as_ref().and_then(|w| crate::macos::window(w)) {
                        self.dock_hider.borrow_mut().show();
                        crate::macos::show(&win);
                    }
                    #[cfg(not(target_os = "macos"))]
                    if let Some(win) = &self.window {
                        win.set_visible(true);
                    }
                }
                WindowCmd::Quit => {
                    #[cfg(target_os = "macos")]
                    if let Some(native) = &self.native {
                        native.mark_quitting();
                    }
                    self.quit_requested = true;
                }
                WindowCmd::InterceptClose => {
                    self.intercept_close = cfg!(target_os = "macos");
                }
                WindowCmd::Unknown(_) => {}
            }
        }

        let requests: Vec<(ClientRequest, ReplyFn)> =
            engine.queues.requests.borrow_mut().drain(..).collect();
        for (req, reply) in requests {
            self.handle_client_request(req, reply);
        }
    }

    fn handle_client_request(&mut self, req: ClientRequest, reply: ReplyFn) {
        match req.kind {
            Request::Clipboard => {
                let text = platform::clipboard_text();
                reply(json!(text), "");
            }
            Request::OpenURL => match platform::open_url(&req.text) {
                Ok(()) => reply(Value::Null, ""),
                Err(e) => reply(Value::Null, &e),
            },
            Request::Notify => {
                #[cfg(target_os = "macos")]
                crate::macos::notify(&req.title, &req.text);
                reply(Value::Null, "");
            }
            Request::Badge => {
                #[cfg(target_os = "macos")]
                crate::macos::set_badge(&req.text);
                reply(Value::Null, "");
            }
            Request::OpenDialog | Request::SaveDialog => {
                #[cfg(target_os = "macos")]
                {
                    if let Some(native_win) =
                        self.window.as_ref().and_then(|w| crate::macos::window(w))
                    {
                        let save = req.kind == Request::SaveDialog;
                        let reply = RefCell::new(Some(reply));
                        let wake = self.wake.clone();
                        crate::macos::file_dialog(
                            &native_win,
                            crate::macos::FileDialog {
                                save,
                                title: req.title,
                                name: req.name,
                                types: req.types,
                                folders: req.folders,
                                multiple: req.multiple,
                            },
                            move |paths, ok| {
                                if let Some(reply) = reply.borrow_mut().take() {
                                    if !ok || paths.is_empty() {
                                        reply(Value::Null, "");
                                    } else if save {
                                        reply(json!(paths[0].to_string_lossy()), "");
                                    } else {
                                        let list: Vec<String> = paths
                                            .iter()
                                            .map(|p| p.to_string_lossy().into_owned())
                                            .collect();
                                        reply(json!(list), "");
                                    }
                                    if let Some(w) = &wake {
                                        w.wake();
                                    }
                                }
                            },
                        );
                        return;
                    }
                }
                reply(Value::Null, REPLY_UNSUPPORTED);
            }
            Request::Unknown(_) => reply(Value::Null, REPLY_UNSUPPORTED),
        }
    }
}

impl Transport for SessionTransport {
    fn attached(&mut self, window: Arc<Window>, wake: Wake) -> Result<(), Error> {
        let pending = self
            .init
            .take()
            .ok_or("SessionTransport::attached called twice")?;
        let wake_fn: WakeFn = {
            let wake_c = wake.clone();
            Arc::new(move || wake_c.wake())
        };
        if let Some(slot) = &pending.wake_slot {
            install_wake(slot, wake_fn.clone());
        }
        let dev = WgpuDevice::with_window_blocking(window.clone(), pending.device_options)
            .map_err(|e| -> Error { Box::new(e) })?;
        let renderer = Renderer::new(dev).map_err(|(e, _)| -> Error { Box::new(e) })?;
        let audio_fetch: Option<audio::FetchFn> = pending.fetch.clone().map(|f| {
            Arc::new(move |src: &str| f(src).map_err(|e| -> Error { e.into() })) as audio::FetchFn
        });
        let sounds = audio::Store::new(audio_fetch);
        let size = window.inner_size();
        let dpr = window.scale_factor() as f32;
        let viewport = (
            (size.width as f32 / dpr).round() as i32,
            (size.height as f32 / dpr).round() as i32,
        );
        let mut engine = ClientEngine::new(
            pending.connection,
            renderer,
            &pending.options,
            Some(wake_fn),
            pending.fetch,
            sounds,
            pending.cookies,
            Some(viewport),
            dpr,
        );
        engine.ui_session.start_connect_timer(Instant::now());

        {
            let win = window.clone();
            engine.ui_mut().set_cursor = Some(Box::new(move |name| {
                win.set_cursor(map_cursor(name));
            }));
        }

        #[cfg(target_os = "macos")]
        {
            let menu_events = engine.queues.events.clone();
            let menu_wake = wake.clone();
            let status_events = engine.queues.events.clone();
            let status_wake = wake.clone();
            let native = crate::macos::Native::with_status(
                move |tag| {
                    menu_events.borrow_mut().push((0, "menu".into(), json!(tag)));
                    menu_wake.wake();
                },
                move |tag| {
                    status_events
                        .borrow_mut()
                        .push((0, "status".into(), json!(tag)));
                    status_wake.wake();
                },
                platform::quit_allowed,
            );
            native.filter_quit();
            self.native = Some(native);

            let dock = self.dock_hider.clone();
            self.resign_observer = Some(crate::macos::watch_app_resign(move || {
                dock.borrow_mut().resigned();
            }));
        }

        self.window = Some(window);
        self.wake = Some(wake);
        self.engine = Some(engine);
        Ok(())
    }

    fn pump(&mut self) -> bool {
        let dirty = match self.engine.as_mut() {
            Some(engine) => engine.pump(Instant::now()),
            None => false,
        };
        self.process_host_queues();
        dirty
    }

    fn input(&mut self, input: Input) {
        if let Some(engine) = self.engine.as_mut() {
            engine.input(input, Instant::now());
        }
        self.process_host_queues();
    }

    fn draw(&mut self, frame: Frame) -> DrawResult {
        let res = match self.engine.as_mut() {
            Some(engine) => engine.draw(frame, Instant::now()),
            None => DrawResult::default(),
        };
        self.process_host_queues();
        res
    }

    fn partial_draw(&mut self, frame: Frame) -> bool {
        self.engine
            .as_mut()
            .is_some_and(|engine| engine.partial_draw(frame))
    }

    fn present(&mut self) -> bool {
        self.engine
            .as_mut()
            .is_some_and(|engine| engine.present())
    }

    fn tick_in(&self) -> Option<Duration> {
        self.engine.as_ref()?.tick_in(Instant::now())
    }

    fn note_tick(&mut self) {
        if let Some(engine) = self.engine.as_mut() {
            engine.note_tick(Instant::now());
        }
        self.process_host_queues();
    }

    fn animation_every(&self) -> Duration {
        self.engine
            .as_ref()
            .map_or(Duration::ZERO, |e| e.gpu.animation_every())
    }

    fn animation_is_invisible(&self) -> bool {
        self.engine
            .as_ref()
            .is_some_and(|e| e.gpu.animation_is_invisible())
    }

    fn window_drag_at(&mut self, x: f32, y: f32) -> bool {
        self.engine
            .as_mut()
            .is_some_and(|e| e.ui_session.window_drag_at(x, y))
    }

    fn fullscreen(&mut self, on: bool) {
        if let Some(engine) = self.engine.as_mut() {
            let _ = engine.ui_session.note_fullscreen(on);
        }
    }

    fn visible(&mut self, on: bool) {
        if let Some(engine) = self.engine.as_mut() {
            let _ = engine.ui_session.note_visible(on);
        }
    }

    fn system_changed(&mut self) {
        if let Some(engine) = self.engine.as_mut() {
            engine.system_changed();
        }
    }

    fn close_requested(&mut self) -> bool {
        #[cfg(target_os = "macos")]
        let quitting = self.native.as_ref().is_some_and(|n| n.quitting());
        #[cfg(not(target_os = "macos"))]
        let quitting = false;

        if self.intercept_close && !quitting && !self.quit_requested {
            if let Some(engine) = self.engine.as_mut() {
                let _ = engine.ui_session.session_mut().event(0, "close", Value::Null);
            }
            return false;
        }
        true
    }

    fn should_quit(&self) -> bool {
        self.quit_requested
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caution_gpu::gputest;
    use caution_proto::transport::channel_pair;

    #[test]
    fn client_engine_mount_button_menu_render_and_event_roundtrip() {
        let (mut server, client) = channel_pair();
        let dev = gputest::Device::new();
        let renderer = Renderer::new(dev).map_err(|(e, _)| e).unwrap();
        let sounds = audio::Store::with_sink_opener(None, Arc::new(|| Err("headless".into())));
        let opts = Options {
            in_window_menu: true,
            ..Options::default()
        };
        let mut engine = ClientEngine::new(
            Box::new(client),
            renderer,
            &opts,
            None,
            None,
            sounds,
            Arc::new(CookieJar::at(None)),
            Some((320, 200)),
            2.0,
        );

        let mount = json!({
            "t": "mount",
            "seq": 1,
            "title": "Demo Window",
            "menu": [{
                "title": "File",
                "items": [{"id": 7, "title": "Open", "key": "cmd+o"}]
            }],
            "root": {
                "id": 1,
                "type": "panel",
                "p": {
                    "frame": [0, 0, 320, 200],
                    "on": ["click"]
                },
                "kids": [{
                    "id": 2,
                    "type": "button",
                    "p": {
                        "frame": [10, 40, 120, 32],
                        "label": "Press",
                        "on": ["click"]
                    }
                }]
            }
        });
        server.send(&serde_json::to_vec(&mount).unwrap()).unwrap();

        let now = Instant::now();
        assert!(engine.pump(now));
        assert_eq!(engine.take_title().as_deref(), Some("Demo Window"));
        assert!(engine.ui_session.mounted());
        assert!(engine.ui().menubar.is_some());

        let frame = Frame {
            view_w: 320.0,
            view_h: 200.0,
            dev_w: 640,
            dev_h: 400,
            dpr: 2.0,
            time: 0.0,
            skip_unpainted: true,
        };
        let res = engine.draw(frame, now);
        assert!(res.painted);
        assert!(!res.stopped && !res.empty && !res.oversized);
        assert!(engine.present());

        // Click the button (shifted down by menubar_h) and verify click event round-trips.
        let click_y = caution_ui::menubar_h() + 50.0;
        engine.input(Input::PointerMove(40.0, click_y), now);
        engine.input(
            Input::Button {
                button: MouseButton::Left,
                down: true,
                x: 40.0,
                y: click_y,
                modifiers: ModifiersState::empty(),
            },
            now,
        );
        engine.input(
            Input::Button {
                button: MouseButton::Left,
                down: false,
                x: 40.0,
                y: click_y,
                modifiers: ModifiersState::empty(),
            },
            now,
        );

        let mut received = Vec::new();
        while let Ok(Some(bytes)) = server.receive() {
            received.push(serde_json::from_slice::<Value>(&bytes).unwrap());
        }
        assert!(
            received
                .iter()
                .any(|m| m["t"] == "ev" && m["id"] == 2 && m["ev"] == "click"),
            "expected button click event on server channel, got {received:?}"
        );
    }

    #[test]
    fn blocking_conn_transport_bridges_reader_and_writer() {
        let (tx_s2c, rx_s2c) = std::sync::mpsc::channel::<Vec<u8>>();
        let (tx_c2s, rx_c2s) = std::sync::mpsc::channel::<Vec<u8>>();
        let tx_close = tx_s2c.clone();
        let (mut transport, slot) = BlockingConnTransport::spawn(
            move || {
                rx_s2c
                    .recv()
                    .map_err(|_| io::Error::from(io::ErrorKind::UnexpectedEof))
            },
            move |data| {
                tx_c2s
                    .send(data.to_vec())
                    .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))
            },
            move || {
                let _ = tx_close;
            },
        );
        let woke = Arc::new(AtomicBool::new(false));
        let woke_c = woke.clone();
        install_wake(
            &slot,
            Arc::new(move || woke_c.store(true, Ordering::SeqCst)),
        );
        tx_s2c.send(b"hello".to_vec()).unwrap();
        let mut got = None;
        for _ in 0..50 {
            if let Some(msg) = transport.receive().unwrap() {
                got = Some(msg);
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(got.as_deref(), Some(b"hello".as_slice()));
        assert!(woke.load(Ordering::SeqCst));
        transport.send(b"reply").unwrap();
        assert_eq!(rx_c2s.recv().unwrap(), b"reply");
    }

    #[test]
    fn client_engine_draw_flushes_build_frame_events() {
        let (mut server, client) = channel_pair();
        let dev = gputest::Device::new();
        let renderer = Renderer::new(dev).map_err(|(e, _)| e).unwrap();
        let sounds = audio::Store::with_sink_opener(None, Arc::new(|| Err("headless".into())));
        let opts = Options::default();
        let mut engine = ClientEngine::new(
            Box::new(client),
            renderer,
            &opts,
            None,
            None,
            sounds,
            Arc::new(CookieJar::at(None)),
            Some((320, 200)),
            2.0,
        );

        let mount = json!({
            "t": "mount",
            "seq": 1,
            "root": {
                "id": 1,
                "type": "panel",
                "p": { "frame": [0, 0, 320, 200] },
                "kids": [{
                    "id": 2,
                    "type": "table",
                    "p": {
                        "frame": [0, 0, 320, 200],
                        "columns": [
                            {"key": "name", "title": "Name", "width": 160},
                            {"key": "val", "title": "Value", "width": 160}
                        ],
                        "rowCount": 25,
                        "on": ["visible-range"]
                    }
                }]
            }
        });
        server.send(&serde_json::to_vec(&mount).unwrap()).unwrap();

        let now = Instant::now();
        assert!(engine.pump(now));
        assert!(engine.ui_session.mounted());

        // Drain any pre-draw messages (none should be visible-range yet).
        while let Ok(Some(_)) = server.receive() {}

        let frame = Frame {
            view_w: 320.0,
            view_h: 200.0,
            dev_w: 640,
            dev_h: 400,
            dpr: 2.0,
            time: 0.0,
            skip_unpainted: true,
        };
        let res = engine.draw(frame, now);
        assert!(res.painted);

        // Immediately after draw (without calling pump/input), visible-range must be flushed.
        let mut received = Vec::new();
        while let Ok(Some(bytes)) = server.receive() {
            received.push(serde_json::from_slice::<Value>(&bytes).unwrap());
        }
        assert!(
            received.iter().any(|m| {
                m["t"] == "ev"
                    && m["id"] == 2
                    && m["ev"] == "visible-range"
                    && m["value"]["start"].as_i64() == Some(0)
                    && m["value"]["end"].as_i64().unwrap_or(0) > 0
            }),
            "expected visible-range flushed during draw, got {received:?}"
        );
    }

    #[test]
    fn client_engine_uses_options_fetch() {
        let (mut server, client) = channel_pair();
        let dev = gputest::Device::new();
        let renderer = Renderer::new(dev).map_err(|(e, _)| e).unwrap();
        let sounds = audio::Store::with_sink_opener(None, Arc::new(|| Err("headless".into())));
        let fetched: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let fetched_c = fetched.clone();
        let font_bytes: Arc<[u8]> =
            Arc::from(&include_bytes!("../../caution-text/fonts/go/Go-Mono-Bold.ttf")[..]);
        let opts = Options {
            fetch: Some(Arc::new(move |src: &str| {
                fetched_c.lock().unwrap().push(src.to_string());
                if src == "/fonts/test-sha256" {
                    Ok(font_bytes.to_vec())
                } else {
                    Err(format!("unexpected {src}"))
                }
            })),
            ..Options::default()
        };
        let mut engine = ClientEngine::new(
            Box::new(client),
            renderer,
            &opts,
            None,
            None,
            sounds,
            Arc::new(CookieJar::at(None)),
            Some((320, 200)),
            2.0,
        );
        assert!(engine.gpu.renderer.images.fetch.is_some());

        let mount = json!({
            "t": "mount",
            "seq": 1,
            "resources": {
                "fonts": [{"family": "OptMono", "srcs": ["/fonts/test-sha256"]}]
            },
            "fonts": { "ui": "OptMono" },
            "root": {
                "id": 1,
                "type": "label",
                "p": { "frame": [0, 0, 200, 30], "text": "hello" }
            }
        });
        server.send(&serde_json::to_vec(&mount).unwrap()).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while !engine.ui_session.mounted() || engine.ui_session.fonts_loading() > 0 {
            assert!(Instant::now() < deadline, "timed out waiting for font mount");
            let _ = engine.pump(Instant::now());
            thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            fetched.lock().unwrap().as_slice(),
            &["/fonts/test-sha256".to_string()]
        );
    }
}
