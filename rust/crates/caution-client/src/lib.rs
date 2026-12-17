//! Native window and damage-driven client event loop.
pub mod audio;
pub mod cookies;
pub mod filedrop;
pub mod frameloop;
pub mod input;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod pacer;
pub mod platform;
pub mod session;
pub mod shot;
pub mod stats;
pub mod winserver;

pub use frameloop::DrawResult;
pub use input::Input;
pub use session::FetchFn;

use std::{
    fmt, io,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{Key, ModifiersState, NamedKey},
    window::{Fullscreen, Window, WindowId},
};

pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// Returned by [`run`] when macOS WindowServer exits unexpectedly (Go `ErrWindowServerGone`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowServerGone;

impl fmt::Display for WindowServerGone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("caution: the window server went away")
    }
}

impl std::error::Error for WindowServerGone {}

enum Event {
    Wake,
    Display,
    Fullscreen(bool),
    SystemChanged,
    Quit,
}

#[derive(Clone)]
pub struct Wake {
    proxy: EventLoopProxy<Event>,
    kick: Arc<OnceLock<pacer::Kick>>,
}

impl Wake {
    pub fn wake(&self) {
        let _ = self.proxy.send_event(Event::Wake);
        if let Some(kick) = self.kick.get() {
            kick.kick();
        }
    }
}

/// Client window and screenshot options (port of Go `terminal.Options`).
#[derive(Clone)]
pub struct Options {
    pub title: String,
    pub w: u32,
    pub h: u32,
    pub max_fps: u32,
    pub maximized: bool,
    pub fullscreen: bool,
    pub hide_cursor: bool,
    pub exit_on_input: bool,
    pub custom_titlebar: bool,
    /// Cross-platform titlebar toolbar style (`"compact"`, `"tall"`, `"unified"`, or `""`).
    pub titlebar_style: String,
    #[cfg(target_os = "macos")]
    pub toolbar_style: macos::ToolbarStyle,
    pub app_id: String,
    pub in_window_menu: bool,
    pub menu_auto_hide: bool,
    pub on_window: Option<Arc<dyn Fn(i32, i32, bool) + Send + Sync>>,
    /// Optional asset fetcher for `/fonts/<sha256>`, images, and sounds.
    pub fetch: Option<FetchFn>,
    /// When non-empty, runs completely headless at 2× offscreen and saves PNG(s) here.
    pub shot: String,
    pub settle_ms: f64,
    pub clicks: String,
    pub frames: usize,
    pub frame_ms: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            title: "caution".into(),
            w: 1180,
            h: 780,
            max_fps: 0,
            maximized: false,
            fullscreen: false,
            hide_cursor: false,
            exit_on_input: false,
            custom_titlebar: false,
            titlebar_style: String::new(),
            #[cfg(target_os = "macos")]
            toolbar_style: macos::ToolbarStyle::None,
            app_id: String::new(),
            in_window_menu: false,
            menu_auto_hide: false,
            on_window: None,
            fetch: None,
            shot: String::new(),
            settle_ms: 0.0,
            clicks: String::new(),
            frames: 1,
            frame_ms: 0.0,
        }
    }
}

impl Options {
    #[cfg(target_os = "macos")]
    fn effective_toolbar_style(&self) -> macos::ToolbarStyle {
        if self.toolbar_style != macos::ToolbarStyle::None {
            self.toolbar_style
        } else {
            macos::ToolbarStyle::parse(&self.titlebar_style)
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub view_w: f32,
    pub view_h: f32,
    pub dev_w: u32,
    pub dev_h: u32,
    pub dpr: f32,
    pub time: f32,
    pub skip_unpainted: bool,
}

pub trait Transport {
    fn attached(&mut self, window: Arc<Window>, wake: Wake) -> Result<(), Error>;
    fn pump(&mut self) -> bool;
    fn input(&mut self, input: Input);
    fn draw(&mut self, frame: Frame) -> DrawResult;
    fn present(&mut self) -> bool;
    /// Optional fast path for animation-only ticks (Go `RenderPartial`). Return `true` if
    /// partial animation rendering succeeded (caller will then call `present()`).
    fn partial_draw(&mut self, _frame: Frame) -> bool {
        false
    }
    fn tick_in(&self) -> Option<Duration> {
        None
    }
    fn note_tick(&mut self) {}
    fn animation_every(&self) -> Duration {
        Duration::ZERO
    }
    fn animation_is_invisible(&self) -> bool {
        false
    }
    fn window_drag_at(&mut self, _x: f32, _y: f32) -> bool {
        false
    }
    fn fullscreen(&mut self, _on: bool) {}
    fn visible(&mut self, _on: bool) {}
    fn system_changed(&mut self) {}
    /// Called on `WindowEvent::CloseRequested`; return `false` to intercept close.
    fn close_requested(&mut self) -> bool {
        true
    }
    /// Return `true` when the server requested `Window::Quit`.
    fn should_quit(&self) -> bool {
        false
    }
}

/// Runs a complete in-process caution terminal from blocking message `read` / `write` / `close`
/// callbacks (such as one end of `caution::mem_pair()`).
///
/// - When `opts.shot` is non-empty, runs completely headless (no winit window) using
///   `caution_proto::UiSession` + `caution_gpu::Offscreen` at 2× and saves opaque PNG(s).
/// - Otherwise opens a native winit window backed by `WgpuDevice`, `Renderer`, `UiSession`,
///   `CautionWidgets`, and platform shims. Must be called on the main thread in window mode.
pub fn run_conn(
    read: impl FnMut() -> io::Result<Vec<u8>> + Send + 'static,
    write: impl FnMut(&[u8]) -> io::Result<()> + Send + 'static,
    close: impl Fn() + Send + Sync + 'static,
    opts: Options,
) -> Result<(), Error> {
    let (conn, wake_slot) = session::BlockingConnTransport::spawn(read, write, close);
    run_proto_with_wake(Box::new(conn), Some(wake_slot), opts)
}

/// Runs a complete caution terminal over any nonblocking [`caution_proto::Transport`].
pub fn run_proto_transport(
    transport: Box<dyn caution_proto::Transport>,
    opts: Options,
) -> Result<(), Error> {
    run_proto_with_wake(transport, None, opts)
}

fn run_proto_with_wake(
    transport: Box<dyn caution_proto::Transport>,
    wake_slot: Option<session::WakeSlot>,
    mut opts: Options,
) -> Result<(), Error> {
    if opts.w == 0 {
        opts.w = 1180;
    }
    if opts.h == 0 {
        opts.h = 780;
    }
    if opts.title.is_empty() {
        opts.title = "caution".into();
    }
    let fetch = opts.fetch.clone();
    if !opts.shot.is_empty() {
        return shot::run_shot_transport(transport, wake_slot, opts, fetch);
    }
    let session_transport = session::SessionTransport::new(transport, wake_slot, opts.clone(), fetch);
    run(session_transport, opts)
}

pub fn run<T: Transport + 'static>(transport: T, mut options: Options) -> Result<(), Error> {
    if !platform::on_main_thread() {
        return Err("caution: run must be called on the main thread".into());
    }
    if options.w == 0 {
        options.w = 1180;
    }
    if options.h == 0 {
        options.h = 780;
    }
    if options.title.is_empty() {
        options.title = "caution".into();
    }
    let events = EventLoop::<Event>::with_user_event().build()?;
    let proxy = events.create_proxy();
    let kick_slot = Arc::new(OnceLock::new());
    let wake = Wake {
        proxy: proxy.clone(),
        kick: kick_slot.clone(),
    };
    let server_gone = Arc::new(AtomicBool::new(false));
    #[cfg(target_os = "macos")]
    let _winserver_watch = {
        let gone = server_gone.clone();
        let quit_proxy = proxy.clone();
        winserver::Watch::install(move || {
            gone.store(true, Ordering::SeqCst);
            let _ = quit_proxy.send_event(Event::Quit);
        })
        .ok()
        .flatten()
    };

    let now = Instant::now();
    let exit_trigger = input::ExitTrigger::new(options.exit_on_input, now);
    let mut app = Client {
        transport,
        options,
        wake: wake.clone(),
        kick_slot,
        window: None,
        dirty: true,
        hidden: false,
        system_fullscreen: false,
        animating: false,
        refresh: false,
        last_draw: now,
        start: now,
        tick: None,
        out: Default::default(),
        mods: ModifiersState::empty(),
        pointer: (0., 0.),
        alt: Default::default(),
        exit_trigger,
        last_drag_press: None,
        nested_pending: Arc::new(AtomicBool::new(false)),
        pacer: None,
        error: None,
        #[cfg(target_os = "macos")]
        display: {
            let display_proxy = proxy.clone();
            pacer::DisplayLink::new(move || {
                let _ = display_proxy.send_event(Event::Display);
            })
        },
        #[cfg(target_os = "macos")]
        native: None,
        #[cfg(target_os = "macos")]
        observers: macos::Observers::default(),
    };
    events.run_app(&mut app)?;
    if let Some(e) = app.error {
        return Err(e);
    }
    if server_gone.load(Ordering::SeqCst) {
        return Err(Box::new(WindowServerGone));
    }
    Ok(())
}

struct Client<T> {
    transport: T,
    options: Options,
    wake: Wake,
    kick_slot: Arc<OnceLock<pacer::Kick>>,
    window: Option<Arc<Window>>,
    dirty: bool,
    hidden: bool,
    system_fullscreen: bool,
    animating: bool,
    refresh: bool,
    last_draw: Instant,
    start: Instant,
    tick: Option<Instant>,
    out: frameloop::Presenter,
    mods: ModifiersState,
    pointer: (f32, f32),
    alt: input::AltTap,
    exit_trigger: input::ExitTrigger,
    last_drag_press: Option<Instant>,
    nested_pending: Arc<AtomicBool>,
    pacer: Option<pacer::Pacer>,
    error: Option<Error>,
    #[cfg(target_os = "macos")]
    display: Option<pacer::DisplayLink>,
    #[cfg(target_os = "macos")]
    native: Option<macos::Native>,
    #[cfg(target_os = "macos")]
    observers: macos::Observers,
}

impl<T: Transport> Client<T> {
    fn note_window(&self) {
        let Some(cb) = &self.options.on_window else {
            return;
        };
        if !self.options.shot.is_empty() || self.options.fullscreen || self.system_fullscreen {
            return;
        }
        let Some(w) = &self.window else {
            return;
        };
        let size = w.inner_size();
        let dpr = w.scale_factor();
        let vw = (size.width as f64 / dpr).round() as i32;
        let vh = (size.height as f64 / dpr).round() as i32;
        cb(vw, vh, w.is_maximized());
    }

    fn min_frame(&self) -> Duration {
        let cap = if self.options.max_fps > 0 {
            Duration::from_secs_f64(1. / self.options.max_fps as f64)
        } else {
            Duration::ZERO
        };
        cap.max(self.transport.animation_every())
    }

    fn animating_visibly(&self) -> bool {
        self.animating && !self.hidden && !self.transport.animation_is_invisible()
    }

    fn pump_and_tick(&mut self, now: Instant) {
        self.dirty |= self.transport.pump();
        if self.tick.is_some_and(|at| now >= at) {
            self.transport.note_tick();
            self.dirty = true;
            self.tick = None;
        }
    }

    fn loop_wait(&self, now: Instant, hardware: bool) -> frameloop::LoopWait {
        frameloop::LoopWait {
            animating: self.animating_visibly() && !hardware,
            hidden: self.hidden,
            min_frame: self.min_frame(),
            since_draw: now.duration_since(self.last_draw),
            tick: self.tick.map(|at| at.saturating_duration_since(now)),
            retry: self.out.retry_in(now),
        }
    }

    fn arm_pacer(&self, now: Instant) {
        let Some(pacer) = &self.pacer else {
            return;
        };
        let w = self.loop_wait(now, false);
        match frameloop::pacer_delay(w) {
            Some(d) => pacer.arm(d),
            None => pacer.idle(),
        }
    }

    fn step(&mut self, event_loop: &ActiveEventLoop) {
        stats::STEPS.fetch_add(1, Ordering::Relaxed);
        let now = Instant::now();
        self.pump_and_tick(now);
        if self.transport.should_quit() {
            event_loop.exit();
            return;
        }
        let min_frame = self.min_frame();
        let animated = self.animating_visibly();
        if !animated {
            self.refresh = false;
        }
        #[cfg(target_os = "macos")]
        if let Some(display) = self.display.as_mut() {
            display.set_active(animated);
        }
        #[cfg(target_os = "macos")]
        let hardware = self.display.as_ref().is_some_and(|d| d.is_running());
        #[cfg(not(target_os = "macos"))]
        let hardware = false;

        let retry = self.out.retry_in(now);
        let anim_due = animated
            && (!hardware || self.refresh)
            && now.duration_since(self.last_draw) + frameloop::FRAME_SLACK >= min_frame;
        if !self.hidden && (self.dirty || retry == Some(Duration::ZERO) || anim_due) {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        self.arm_pacer(now);
        let wait = frameloop::next_step(self.loop_wait(now, hardware));
        event_loop.set_control_flow(match wait {
            Some(d) => ControlFlow::WaitUntil(now + d),
            None => ControlFlow::Wait,
        });
    }

    fn build_frame_spec(&self) -> Option<Frame> {
        let w = self.window.as_ref()?;
        let size = w.inner_size();
        if size.width == 0 || size.height == 0 {
            return None;
        }
        let dpr = w.scale_factor() as f32;
        Some(Frame {
            view_w: size.width as f32 / dpr,
            view_h: size.height as f32 / dpr,
            dev_w: size.width,
            dev_h: size.height,
            dpr,
            time: self.start.elapsed().as_secs_f32(),
            skip_unpainted: !self.out.unshown,
        })
    }

    fn draw(&mut self, force_full: bool) {
        if self.hidden {
            return;
        }
        let Some(frame) = self.build_frame_spec() else {
            return;
        };
        let now = Instant::now();
        let retry_due = self.out.retry_in(now) == Some(Duration::ZERO);
        if !force_full
            && !self.dirty
            && !retry_due
            && self.animating_visibly()
            && self.transport.partial_draw(frame)
        {
            self.out
                .present(Instant::now(), || self.transport.present());
            self.last_draw = Instant::now();
            self.refresh = false;
            return;
        }
        let result = self.transport.draw(frame);
        self.animating = result.animating && !result.empty && !result.oversized && !result.stopped;
        self.out
            .frame(result, Instant::now(), || self.transport.present());
        self.last_draw = Instant::now();
        self.dirty = false;
        self.refresh = false;
        self.tick = self
            .transport
            .tick_in()
            .filter(|d| !d.is_zero())
            .map(|d| self.last_draw + d);
    }

    fn handle_redraw(&mut self) {
        let nested = self.nested_pending.swap(false, Ordering::AcqRel);
        if nested {
            stats::STEPS.fetch_add(1, Ordering::Relaxed);
            self.pump_and_tick(Instant::now());
        }
        self.draw(false);
        if nested {
            self.arm_pacer(Instant::now());
        }
    }
}

impl<T: Transport> ApplicationHandler<Event> for Client<T> {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let custom_titlebar =
            self.options.custom_titlebar && self.options.shot.is_empty() && !self.options.fullscreen;
        let attrs = Window::default_attributes()
            .with_title(&self.options.title)
            .with_inner_size(winit::dpi::LogicalSize::new(self.options.w, self.options.h))
            .with_maximized(self.options.maximized)
            .with_fullscreen(
                self.options
                    .fullscreen
                    .then_some(Fullscreen::Borderless(None)),
            );
        #[cfg(target_os = "macos")]
        let attrs = {
            use winit::platform::macos::WindowAttributesExtMacOS;
            if custom_titlebar {
                attrs
                    .with_fullsize_content_view(true)
                    .with_titlebar_transparent(true)
                    .with_title_hidden(true)
            } else {
                attrs
            }
        };
        #[cfg(target_os = "linux")]
        let attrs = {
            use winit::platform::{
                wayland::WindowAttributesExtWayland, x11::WindowAttributesExtX11,
            };
            if self.options.app_id.is_empty() {
                attrs
            } else {
                let attrs = WindowAttributesExtWayland::with_name(
                    attrs,
                    &self.options.app_id,
                    &self.options.app_id,
                );
                WindowAttributesExtX11::with_name(attrs, &self.options.app_id, &self.options.app_id)
            }
        };
        match el.create_window(attrs) {
            Ok(w) => {
                let w = Arc::new(w);
                w.set_cursor_visible(!self.options.hide_cursor);
                w.set_ime_allowed(true);

                let weak_win = Arc::downgrade(&w);
                let nested_flag = self.nested_pending.clone();
                let pacer = pacer::Pacer::new(move |nested| {
                    if nested {
                        nested_flag.store(true, Ordering::Release);
                        if let Some(win) = weak_win.upgrade() {
                            win.request_redraw();
                        }
                    }
                });
                let _ = self.kick_slot.set(pacer.kicker());
                self.pacer = Some(pacer);

                if let Err(e) = self.transport.attached(w.clone(), self.wake.clone()) {
                    self.error = Some(e);
                    el.exit();
                    return;
                }
                #[cfg(target_os = "macos")]
                {
                    let native_mgr = macos::Native::new(|_| {}, platform::quit_allowed);
                    native_mgr.filter_quit();
                    self.native = Some(native_mgr);

                    let sys_proxy = self.wake.proxy.clone();
                    self.observers.extend(macos::watch_system(move || {
                        let _ = sys_proxy.send_event(Event::SystemChanged);
                    }));

                    if let Some(native_win) = macos::window(&w) {
                        let style = self.options.effective_toolbar_style();
                        if custom_titlebar {
                            macos::custom_titlebar(
                                &native_win,
                                style,
                                self.options.w as f64,
                                self.options.h as f64,
                            );
                        }
                        let fs_proxy = self.wake.proxy.clone();
                        self.observers.extend(macos::watch_window(
                            &native_win,
                            style,
                            move |on| {
                                let _ = fs_proxy.send_event(Event::Fullscreen(on));
                            },
                        ));
                    }
                }
                self.window = Some(w);
                self.dirty = true;
            }
            Err(e) => {
                self.error = Some(Box::new(e));
                el.exit();
            }
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, event: Event) {
        match event {
            Event::Wake => self.dirty = true,
            Event::Display => {
                self.refresh = true;
                #[cfg(target_os = "macos")]
                if let Some(display) = &self.display {
                    display.acknowledge();
                }
            }
            Event::Fullscreen(on) => {
                self.system_fullscreen = on;
                self.note_window();
                self.transport.fullscreen(on);
                self.dirty = true;
            }
            Event::SystemChanged => {
                self.transport.system_changed();
                self.dirty = true;
            }
            Event::Quit => {
                #[cfg(target_os = "macos")]
                if let Some(native) = &self.native {
                    native.mark_quitting();
                }
                el.exit();
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        platform::drain_pool(|| self.step(el));
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.window.as_ref().is_none_or(|w| w.id() != id) {
            return;
        }
        let mut input = None;
        match event {
            WindowEvent::CloseRequested => {
                if self.transport.close_requested() {
                    el.exit();
                }
            }
            WindowEvent::RedrawRequested => {
                platform::drain_pool(|| self.handle_redraw());
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.dirty = true;
                self.note_window();
                platform::drain_pool(|| {
                    self.pump_and_tick(Instant::now());
                    self.draw(true);
                    self.arm_pacer(Instant::now());
                });
            }
            WindowEvent::Occluded(hidden) => {
                if self.hidden != hidden {
                    self.hidden = hidden;
                    self.transport.visible(!hidden);
                    if !hidden {
                        self.dirty = true;
                    }
                }
            }
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::Focused(f) => {
                if !f {
                    self.alt.cancel();
                } else {
                    self.transport.system_changed();
                }
                input = Some(Input::Focus(f));
            }
            WindowEvent::CursorMoved { position, .. } => {
                let d = self.window.as_ref().unwrap().scale_factor();
                let (x, y) = ((position.x / d) as f32, (position.y / d) as f32);
                if self.exit_trigger.on_move(x, y, Instant::now()) {
                    el.exit();
                    return;
                }
                self.pointer = (x, y);
                input = Some(Input::PointerMove(x, y));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let now = Instant::now();
                if self.exit_trigger.on_input(now) {
                    el.exit();
                    return;
                }
                self.alt.cancel();
                if button == MouseButton::Left
                    && state == ElementState::Pressed
                    && !self
                        .mods
                        .intersects(ModifiersState::CONTROL | ModifiersState::SHIFT | ModifiersState::ALT)
                    && self.transport.window_drag_at(self.pointer.0, self.pointer.1)
                {
                    if self
                        .last_drag_press
                        .is_some_and(|t| now.duration_since(t) < Duration::from_millis(350))
                    {
                        self.last_drag_press = None;
                        if let Some(w) = &self.window {
                            w.set_maximized(!w.is_maximized());
                            self.note_window();
                        }
                    } else {
                        self.last_drag_press = Some(now);
                        if let Some(w) = &self.window {
                            let _ = w.drag_window();
                        }
                    }
                    return;
                }
                input = Some(Input::Button {
                    button,
                    down: state == ElementState::Pressed,
                    x: self.pointer.0,
                    y: self.pointer.1,
                    modifiers: self.mods,
                });
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if self.exit_trigger.on_input(Instant::now()) {
                    el.exit();
                    return;
                }
                self.alt.cancel();
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (-x * 12., -y * 12.),
                    MouseScrollDelta::PixelDelta(p) => {
                        let d = self.window.as_ref().unwrap().scale_factor();
                        ((-p.x / d) as f32, (-p.y / d) as f32)
                    }
                };
                input = Some(Input::Wheel {
                    x: self.pointer.0,
                    y: self.pointer.1,
                    dx,
                    dy,
                });
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if self.alt.key(
                    event.logical_key == Key::Named(NamedKey::Alt),
                    event.state,
                    event.repeat,
                    self.mods,
                ) {
                    self.transport.input(Input::ToggleMenubar);
                }
                if event.state == ElementState::Pressed
                    && self.exit_trigger.on_input(Instant::now())
                {
                    el.exit();
                    return;
                }
                if event.state == ElementState::Pressed
                    && !self
                        .mods
                        .intersects(ModifiersState::CONTROL | ModifiersState::SUPER)
                {
                    if let Some(text) = event.text.as_ref() {
                        if !text.chars().any(char::is_control) {
                            self.transport.input(Input::Text(text.to_string()));
                        }
                    }
                }
                input = Some(Input::Key {
                    key: event.logical_key,
                    down: event.state == ElementState::Pressed,
                    repeat: event.repeat,
                    modifiers: self.mods,
                });
            }
            WindowEvent::Ime(Ime::Commit(s)) => input = Some(Input::Text(s)),
            WindowEvent::Ime(Ime::Preedit(s, c)) => input = Some(Input::Preedit(s, c)),
            WindowEvent::DroppedFile(path) => {
                self.transport.input(Input::FileDrag(false));
                input = Some(Input::FileDrop(path));
            }
            WindowEvent::HoveredFile(_) => input = Some(Input::FileDrag(true)),
            WindowEvent::HoveredFileCancelled => input = Some(Input::FileDrag(false)),
            _ => {}
        }
        if let Some(i) = input {
            self.transport.input(i);
            self.dirty = true;
        }
    }
}
