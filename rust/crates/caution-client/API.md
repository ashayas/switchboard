# Native client contract

## High-level connection runners (for `caution::native::run` and `caution-demo`)

```rust
pub fn run_conn(
    read: impl FnMut() -> std::io::Result<Vec<u8>> + Send + 'static,
    write: impl FnMut(&[u8]) -> std::io::Result<()> + Send + 'static,
    close: impl Fn() + Send + Sync + 'static,
    opts: Options,
) -> Result<(), Error>

pub fn run_proto_transport(
    transport: Box<dyn caution_proto::Transport>,
    opts: Options,
) -> Result<(), Error>
```

- **`run_conn`** adapts blocking message `read` / `write` / `close` callbacks (e.g. one end of
  `caution::mem_pair()`) via a background reader thread (`session::BlockingConnTransport`) into a
  nonblocking `caution_proto::Transport` and wires `caution_proto::UiSession` (`CautionWidgets`,
  font barriers, platform hooks), `caution_ui::Ui`, `caution_gpu::{WgpuDevice, Renderer, Offscreen}`,
  `audio::Store`, `CookieJar`, `filedrop`, and macOS `objc2` AppKit shims automatically.
- **Headless `--shot` mode**: when `opts.shot` is non-empty, `run_conn` / `run_proto_transport`
  runs completely headless (no winit window) via `shot::run_shot_transport` on
  `caution_gpu::Offscreen::new()`, pumping protocol messages until mounted + fonts settle +
  `opts.settle_ms`, replaying `opts.clicks`, and writing 2× opaque-alpha (`0xff`) PNG(s)
  (`w*2 × h*2`).
- **Window mode**: call on the process main thread. Opens a winit 0.30 window and returns after
  window close (or `Err(WindowServerGone)` if macOS WindowServer exits).

## `Options` (matches Go `terminal.Options`)
- `title: String` (default `"caution"`), `w: u32` / `h: u32` (default `1180`×`780` when `0`)
- `max_fps: u32`, `maximized: bool`, `fullscreen: bool`, `hide_cursor: bool`, `exit_on_input: bool`
- `custom_titlebar: bool`, `titlebar_style: String` (`"compact"`, `"tall"`, `"unified"`),
  `toolbar_style: macos::ToolbarStyle` (macOS), `app_id: String`
- `in_window_menu: bool`, `menu_auto_hide: bool`
- `on_window: Option<Arc<dyn Fn(i32, i32, bool) + Send + Sync>>`
- `fetch: Option<FetchFn>` (default `None`; re-exported at crate root and `session::FetchFn`, alias for `caution_proto::FetchFn` = `Arc<dyn Fn(&str) -> Result<Vec<u8>, String> + Send + Sync>`; threaded into `UiSession` (`Hooks::fetch`, e.g. `/fonts/<sha256>`), `Renderer.images.fetch`, and `audio::Store`)
- `shot: String`, `settle_ms: f64` (default `1500.0` when `0.0`), `clicks: String`,
  `frames: usize` (default `1`), `frame_ms: f64`

## Low-level event-loop contract

```rust
pub fn run<T: Transport + 'static>(transport: T, options: Options) -> Result<(), Error>
```

`Transport` is a nonblocking adapter owned by the winit 0.30 `ApplicationHandler`:
- `attached(Arc<Window>, Wake)`, `pump() -> bool`, `input(Input)`, `draw(Frame) -> DrawResult`,
  `partial_draw(Frame) -> bool`, `present() -> bool`
- `tick_in()`, `note_tick()`, `animation_every()`, `animation_is_invisible()`,
  `window_drag_at(x, y)`, `fullscreen(bool)`, `visible(bool)`, `system_changed()`,
  `close_requested() -> bool`, `should_quit() -> bool`
- `Wake::wake()` posts a winit event and kicks the macOS `kCFRunLoopCommonModes` pacer so wakes
  render even inside modal menu/resize loops. No polling at idle.

## Modules
- `session`: `BlockingConnTransport`, `ClientEngine<D>`, `SessionTransport`, `FetchFn`, `make_measure`.
- `frameloop`: `GpuFrameLoop<D>`, `Presenter` (exponential retry backoff `50ms..=2s`), `DisplayListPool`.
- `shot`: `run_shot_transport`, `run_shot_on_offscreen`, `shot_target`, `capture_png`, `with_shot`,
  `render_png`, `parse_shot_inputs`, `parse_key_chord`, `replay_input`, `frame_path`.
- `audio`: WAV decoder, resampler, native-format/rate `cpal` `Sink`, async `Store`.
- `macos` (`cfg(target_os = "macos")`): `objc2` AppKit shims (`Native`, `Status`, `DockHider`,
  `parse_menu_key`, `custom_titlebar`, `watch_window`, `watch_system`, `watch_occlusion`,
  `watch_app_resign`, `clipboard_png`, `clipboard_text`, `set_clipboard_text`, `file_dialog`,
  `notify`, `set_badge`, `filter_quit`).
- `pacer`, `winserver`, `filedrop`, `cookies`, `platform`, `stats`.
