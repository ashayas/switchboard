# `caution` Rust API (stable mapping of the Go SDK)

This is the contract between the `caution` crate (server-side SDK, port of the Go root package
`github.com/nullentropy/caution` v1.9.3 plus `caution/native`) and the Switchboard core team.
Each Go symbol listed here is one Switchboard uses (plus close relatives so the port is complete).

Status tags:
- **S** (stable): signature and semantics are frozen. Later changes are additive only.
- **P** (provisional): the shape is settled but details may change (usually because another crate's
  API is still landing). Changes will be announced in this file's changelog at the bottom.

Unless a row says otherwise, semantics are the Go semantics 1:1: the same prop keys, the same
JSON, the same op order, the same panics for programmer errors.

---------------------------------------------------------------------------------------------------

## 0. Conventions and design decisions

### 0.1 Naming
- Go `PascalCase` → Rust `snake_case`. Constructors are free functions in the crate root:
  `caution.Panel()` → `caution::panel()`, `caution.Label(s)` → `caution::label(s)`.
- Go `type X string` enums with constant sets (`Align`, `Dock`, `Fit`, `Tone`, …) → Rust `enum`s
  (`caution.AlignStart` → `caution::Align::Start`). Because invalid values can't be expressed, the
  Go `mustBeOneOf` panics simply disappear.
- Go `Type()` → `node_type()` (`type` is a keyword).
- String parameters take `impl Into<String>`. Lists take `impl IntoIterator<Item = T>`, so arrays,
  `Vec`s and iterators all work. Maps (`map[string]string`, `map[string]float64`) take
  `impl IntoIterator<Item = (K, V)>` with `K: Into<String>`, so `[("a", 1.0)]`, `BTreeMap` and
  `HashMap` all work.
- Durations are `std::time::Duration`. Go `int` is `i32` (indices, rows, weights, carets, dirs),
  except child positions, which are `usize`. Go `float64` is `f64`.

### 0.2 `Node` is a cheap clonable handle
```rust
#[derive(Clone)]
pub struct Node(Rc<RefCell<NodeData>>);   // !Send, !Sync
impl PartialEq for Node { /* pointer identity, like Go *Node == */ }
impl Eq for Node {}
impl Hash for Node { /* pointer identity, so HashMap<Node, _> works like map[*Node]_ */ }
impl From<&Node> for Node { /* clone */ }
impl fmt::Debug for Node { /* "Node#id(type)" */ }
```
- Every builder or setter takes `&self` and returns `Node` (a clone of the handle, which is one Rc
  increment), so both styles work:
  ```rust
  let counter = label("0").font_size(13.0).color("$inkDim");   // chain on a temporary
  let btn = button("+").on_click({ let counter = counter.clone(); move || counter.set_text("1"); });
  counter.set_text("2");                                         // later mutation through a captured handle
  ```
- Methods that return `*Node` in Go return `Node`. Methods with no result in Go (`Remove`,
  `Bounds`) return `()`.
- `add`/`insert` return the **child** (as in Go); `kids` returns the parent.
- `kids` takes `impl IntoIterator<Item = impl Into<Node>>`: `[a.clone(), label("x")]`, `vec![..]`
  or `[&a, &b]` (all elements must be the same type: either all `Node` or all `&Node`).
- Nodes work with or without a session. Detached nodes record props and queue no ops; attaching
  them numbers the subtree and emits one `insert` (or a whole `mount`).
- Callbacks are `impl Fn(..) + 'static` and are stored as `Rc<dyn Fn>`. The SDK clones the `Rc` out
  before calling, so a handler may freely mutate its own node, remove it, or replace its handler.
  Use `Cell`/`RefCell` for handler state. `bounds` and the dialog/clipboard replies take `FnOnce`.
- Panics inside mount, handlers and updates are caught (`catch_unwind`), logged with a backtrace,
  and shown as the Go "Internal error" dialog (or the Go crash tree if mount panics), exactly
  like Go's `safely`.

### 0.3 Threading model (explicit)
Go mutates nodes from the session goroutine and uses `Session.Update` to hop onto it from other
goroutines. Rust makes this rule a type-level guarantee:

- **Each session runs on its own OS thread** (the *session thread*). `mount`, every event handler,
  and every update closure run on that thread. In native mode there is one session; its thread
  is a background thread (the main thread runs the window via caution-client).
- `Node` and `Session` are `!Send` (`Rc` inside). They can only be touched on the session thread,
  or on any thread for detached nodes that never cross threads (tests, pure builders).
- To get to the session thread from elsewhere, use one of these:
  1. **`SessionHandle`** (`Send + Sync + Clone`, from `Session::handle()`):
     `handle.update(move |s: &Session| { … })`. The closure must be `Send`, so it can carry
     plain data (strings, Arcs) but not Nodes. It looks state up through `s` or a `Pinned`.
  2. **`Pinned<T>`** (`Send + Sync + Clone`, from `session.pin(value)`): pins a `!Send` value
     (typically `Rc<RefCell<View>>` or a `Node`) to the session thread and gives you a sendable
     ticket for it.
     `pinned.update(move |view: &T| view.borrow_mut().switch_to(agent))` runs on the session
     thread with the value. The value itself lives in a per-session slab on the session thread
     and never leaves it. Dropping the last `Pinned` (on any thread) frees the slot on the
     session thread. This is the direct translation of the Go pattern
     `go func(){ …; v.s.Update(func(){ v.switchTo(a) }) }()`.
  3. **`Session::update(f: impl FnOnce() + 'static)`** on the session thread itself defers `f` to
     run after the current dispatch, in FIFO order with remote updates (same as calling Go
     `Update` from the session goroutine).
- After a flush, updates run in FIFO order and each batch is flushed once (Go: drain
  `takeUpdates`, then `flush`). Updates posted after the session ended are dropped silently
  (as in Go).
- `MountFunc` must be `Send + Sync` because each new connection calls it on that session's thread.

### 0.4 JSON wire compatibility
All outgoing messages are byte-identical to Go's `encoding/json` + gorilla `WriteJSON`:
object keys are sorted (maps), struct-ordered for the node tree (`id`, `type`, `p`, `kids`),
`omitempty` rules match, floats use Go's formatting (`3` not `3.0`; `1e+21`; `1e-7`), and strings
use Go's HTML-safe escaping (`<` → `<`, `>`, `&`, U+2028, U+2029), and each message ends with `\n`.
Prop values are kept as `serde_json::Value`, keeping the integer and float distinction that Go's
static types give (`Weight(600)` → `600`, an int; `W(600.0)` → `600`, a float. Both serialise to
`600`, but `prop_i64`/`prop_f64` and the "same value" check distinguish them like Go's `int` and `float64`).
Incoming messages are parsed with `serde_json` (numbers become `f64`, like Go `any`).

### 0.5 Module layout (one crate for the core team)
```text
caution            Node, Session, constructors, value types, serve_*, http mini-server
caution::native    run, in_bundle, Options                     (feature "native", default on)
caution::wire      = pub use caution_wire::*                   (Go caution/wire)
caution::gfx       = pub use caution_gfx::*                    (Go caution/terminal/gfx)
caution::text      = pub use caution_text::*                   (Go caution/terminal/text)
caution::http      Request, Response, Cookie, handle_func, …   (stand-in for Go net/http)
caution::testing   gputest, proto, render, ui re-exports       (feature "testing", off by default)
```

---------------------------------------------------------------------------------------------------

## 1. Constructors (free functions)

| Go | Rust | Notes | St |
|---|---|---|---|
| `Panel() *Node` | `panel() -> Node` | | S |
| `Label(text string) *Node` | `label(text: impl Into<String>) -> Node` | prop `text` | S |
| `Button(label string) *Node` | `button(label: impl Into<String>) -> Node` | prop `label` | S |
| `VStack() *Node` | `vstack() -> Node` | | S |
| `HStack() *Node` | `hstack() -> Node` | | S |
| `DockPanel() *Node` | `dock_panel() -> Node` | wire type `dock` | S |
| `Flow() *Node` | `flow() -> Node` | | S |
| `Scroll() *Node` | `scroll() -> Node` | | S |
| `Grid(cols []GridCol) *Node` | `grid(cols: impl IntoIterator<Item = GridCol>) -> Node` | | S |
| `Checkbox(label string, checked bool) *Node` | `checkbox(label: impl Into<String>, checked: bool) -> Node` | | S |
| `IconButton(icon Icon, label string) *Node` | `icon_button(icon: Icon, label: impl Into<String>) -> Node` | sets `icon`, `tip`=label | S |
| `TextField(value string) *Node` | `text_field(value: impl Into<String>) -> Node` | | S |
| `Textarea(value string) *Node` | `textarea(value: impl Into<String>) -> Node` | | S |
| `Image(src string) *Node` | `image(src: impl Into<String>) -> Node` | | S |
| `Select(options []string, selected int) *Node` | `select<S: Into<String>>(options: impl IntoIterator<Item = S>, selected: i32) -> Node` | `options` is a JSON string array | S |
| `Radio(options []string, selected int) *Node` | `radio(options, selected: i32) -> Node` | same shape as `select` | S |
| `TabBar(options []string, selected int) *Node` | `tab_bar(options, selected: i32) -> Node` | | S |
| `Progress(value float64) *Node` | `progress(value: f64) -> Node` | | S |
| `Slider(min, max, value float64) *Node` | `slider(min: f64, max: f64, value: f64) -> Node` | | S |
| `Dialog(title string) *Node` | `dialog(title: impl Into<String>) -> Node` | anchored to all four edges at 0 | S |
| `HSplit() *Node` / `VSplit()` | `hsplit() -> Node` / `vsplit()` | `axis` = `"h"`/`"v"` | S |
| `Shader(fx FX) *Node` | `shader(fx: FX) -> Node` | props `frag`, `animate` (only if true), `uniforms` (only if non-empty) | S |
| `Glass() *Node` | `glass() -> Node` | | S |
| `Veil() *Node` | `veil() -> Node` | anchored to all four edges at 0 | S |
| `RichText(spans ...Span) *Node` | `rich_text(spans: impl IntoIterator<Item = Span>) -> Node` | | S |
| `Table(cols []Col, rowCount int) *Node` | `table(cols: impl IntoIterator<Item = Col>, row_count: i32) -> Node` | subscribes `visibleRange` | S |
| `Tree(cols []Col, items []TreeItem) *Node` | `tree(cols, items: Vec<TreeItem>) -> Node` | | S |
| `TermGrid() *Node` | `term_grid() -> Node` | | S |
| `Px(v float64) *float64` | `px(v: f64) -> Option<f64>` | `Some(v)`; for `A { left: px(0.0), .. }` | S |

## 2. Value types

| Go | Rust | Notes | St |
|---|---|---|---|
| `type A struct{ Left, Right, Top, Bottom, CenterX, CenterY *float64 }` | `#[derive(Clone, Copy, Default, Debug, PartialEq)] pub struct A { pub left: Option<f64>, pub right, pub top, pub bottom, pub center_x, pub center_y }` | builder methods too: `A::new().left(20.0).top(14.0)`; `A::FILL` / `A::fill()` = all four edges at 0. JSON keys `left,right,top,bottom,centerX,centerY` | S |
| `type Align string` + `AlignStart/Center/End/Stretch` | `pub enum Align { Start, Center, End, Stretch }` | `as_str()` | S |
| `type GridCol struct{ Px, Weight float64; Align Align }` | `pub struct GridCol { pub px: f64, pub weight: f64, pub align: Option<Align> }` + `GridCol::fixed(px)`, `GridCol::fill(weight)`, `GridCol::content()`, `.align(Align)` | `Default` = content column | S |
| `type Span struct{Text; Bold, Italic, Mono bool; Color, Bg, Action string; Underline bool; Tip, Font string}` | `#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)] pub struct Span { pub text: String, pub bold: bool, pub italic: bool, pub mono: bool, pub color: String, pub bg: String, pub action: String, pub underline: bool, pub tip: String, pub font: String }` | builders: `Span::new(text).bold().mono().color(c).bg(c).action(a).underline().tip(t).font(f).italic()`. `impl From<&str>`/`From<String>`. JSON tags and omitempty as in Go | S |
| `type FX struct{ Frag string; Animate bool; Uniforms map[string]float64 }` | `#[derive(Clone, Default, Debug)] pub struct FX { pub frag: String, pub animate: bool, pub uniforms: BTreeMap<String, f64> }` | builder: `FX::new(frag).animate(true).uniform("k", 1.0).uniforms([(k, v)])` | S |
| `URate, URateEase, UFPS` | `pub const U_RATE: &str`, `U_RATE_EASE`, `U_FPS` | values from wire | S |
| `type Icon string`, `IconTrash` | `pub struct Icon(pub Cow<'static, str>)`, `Icon::TRASH`, `Icon::new(s)` | | S |
| `type Dock string` + `DockTop…DockFill` | `pub enum Dock { Top, Bottom, Left, Right, Fill }` | | S |
| `type Fit string` + `FitContain/Cover/Fill` | `pub enum Fit { Contain, Cover, Fill }` | | S |
| `type MouseCursor string` + consts | `pub enum MouseCursor { Arrow, Pointer, Text, ColResize, RowResize }` | | S |
| `type SortDir` + `SortAsc/SortDesc` | `pub enum SortDir { Asc, Desc }` | | S |
| `type ColKind` + `ColText/Button/Checkbox/Progress` | `pub enum ColKind { Text, Button, Checkbox, Progress }` (`Default` = `Text`) | | S |
| `type Col struct{ Key, Title string; Weight, Width float64; Kind ColKind }` | `pub struct Col { pub key: String, pub title: String, pub weight: f64, pub width: f64, pub kind: ColKind }` + `Col::new(key, title).weight(w).width(px).kind(k)` | | S |
| `type TreeItem struct{ Key string; Cells []string; Kids []TreeItem }` | `pub struct TreeItem { pub key: String, pub cells: Vec<String>, pub kids: Vec<TreeItem> }` | | S |
| `type ContextItem struct{ Title string; Sep, Checked, Disabled bool; OnPick func() }` | `#[derive(Clone, Default)] pub struct ContextItem { pub title: String, pub sep: bool, pub checked: bool, pub disabled: bool, pub on_pick: Option<Rc<dyn Fn()>> }` | builders: `ContextItem::new(title, f)`, `ContextItem::sep()`, `.checked(b)`, `.disabled(b)` | S |
| `type SelectionItem struct{ Title string; Sep bool; OnPick func(start, end int) }` | `pub struct SelectionItem { pub title: String, pub sep: bool, pub on_pick: Option<Rc<dyn Fn(i32, i32)>> }` + `SelectionItem::new(title, f)`, `SelectionItem::sep()` | | S |
| `type Menu struct{ Title string; Items []MenuItem; App bool }` | `#[derive(Clone, Default)] pub struct Menu { pub title: String, pub items: Vec<MenuItem>, pub app: bool }` + `Menu::new(title, items)`, `.app()` | | S |
| `type MenuItem struct{ Title, Key string; OnPick func(); Sep bool; Items []MenuItem; Checked, Disabled bool }` | `#[derive(Clone, Default)] pub struct MenuItem { pub title: String, pub key: String, pub on_pick: Option<Rc<dyn Fn()>>, pub sep: bool, pub items: Vec<MenuItem>, pub checked: bool, pub disabled: bool }` | builders `MenuItem::new(title, f)`, `MenuItem::sep()`, `MenuItem::submenu(title, items)`, `.key(k)`, `.checked(b)`, `.disabled(b)`. An invalid `key` panics in `set_menu`, as in Go | S |
| `type StatusItem struct{ Title string; Spans []StatusSpan; Size float64; Items []MenuItem; Image []byte; Template bool }` | `#[derive(Clone, Default)] pub struct StatusItem { pub title: String, pub spans: Vec<StatusSpan>, pub size: f64, pub items: Vec<MenuItem>, pub image: Vec<u8>, pub template: bool }` | `image` is sent as base64 (Go `[]byte` JSON) | S |
| `type StatusSpan struct{ Text string; Tone Tone }` | `pub struct StatusSpan { pub text: String, pub tone: Tone }` + `StatusSpan::new(text, tone)` | | S |
| `type Tone` + `TonePlain/Dim/Warn/Crit` | `pub enum Tone { Plain, Dim, Warn, Crit }` (`Default` = `Plain`, JSON `""`) | | S |
| `type File struct{ Name, Type string; Data []byte }` | `#[derive(Clone, Debug)] pub struct File { pub name: String, pub type_: String, pub data: Vec<u8> }` | | S |
| `type FileDialog struct{ Title, Name string; Types []string; Folders, Multiple bool }` | `#[derive(Clone, Default)] pub struct FileDialog { pub title, pub name: String, pub types: Vec<String>, pub folders: bool, pub multiple: bool }` | | S |
| `type TextOpts struct{ Family string; Weight int; Italic, Mono bool }` | `#[derive(Clone, Default)] pub struct TextOpts { pub family: String, pub weight: i32, pub italic: bool, pub mono: bool }` | | S |
| `type Motion = wire.Motion`, `MotionSystem/Full/Reduced` | `pub use wire::Motion` (`Motion::System`, `::Full`, `::Reduced`) | | P (wire) |
| `type ColorScheme = wire.ColorScheme`, `SchemeLight/Dark` | `pub use wire::ColorScheme` (`::Light`, `::Dark`) | | P (wire) |
| `ErrUnsupported`, `ErrDisconnected` | `caution::Error::Unsupported`, `Error::Disconnected` | `pub enum Error { Unsupported, Disconnected, Client(String), Io(io::Error), Tls(String), Other(String) }`, `impl std::error::Error` | S |
| `MetricsCompact`, `MetricsComfortable` (vars) | `pub fn metrics_compact() -> BTreeMap<String, f64>`, `pub fn metrics_comfortable() -> …` | same 14 keys and values | S |
| `TermRun`, `UnderStyle`, `TermCursor`, `CursorShape` | `pub struct TermRun { pub x: i32, pub text: String, pub cells: i32, pub fg, pub bg: String, pub bold, pub italic, pub faint, pub under: bool, pub under_style: Option<UnderStyle>, pub under_color: String, pub strike: bool }`; `pub enum UnderStyle { Single, Double, Curly, Dotted, Dashed }`; `pub struct TermCursor { pub x, pub y, pub cells: i32, pub visible, pub blink: bool, pub shape: Option<CursorShape>, pub ch, pub fg, pub bg: String }`; `pub enum CursorShape { Block, Bar, Underline }` | JSON tags (`t`, `w`, `f`, `b`, `bo`, `it`, `fa`, `u`, `us`, `uc`, `s`, `v`, `blink`, `shape`, `ch`) and omitempty as in Go | S |
| `TermInput{Key, Text string; Paste, Ctrl, Alt, Shift, Meta bool}` | `pub struct TermInput { pub key: String, pub text: String, pub paste: bool, pub ctrl: bool, pub alt: bool, pub shift: bool, pub meta: bool }` | | S |
| `TermMouse{Kind; X, Y, Button, Dx, Dy, Count int; Shift, Ctrl, Alt bool}`, `MouseKind` + consts | `pub struct TermMouse { pub kind: MouseKind, pub x, pub y, pub button, pub dx, pub dy, pub count: i32, pub shift, pub ctrl, pub alt: bool }`; `pub enum MouseKind { Press, Release, Drag, Wheel, Motion, Other(String) }` | | S |

## 3. `Node` methods

All are `&self` methods returning `Node` unless shown otherwise. *Prop* is the wire prop key
(the Go `wire.Prop*` constant value). "Subscribes" means the event name is appended to the `on`
prop once (Go `subscribe`).

### 3.1 Tree

| Go | Rust | Notes | St |
|---|---|---|---|
| `Add(child *Node) *Node` | `add(&self, child: impl Into<Node>) -> Node` | returns **child**. Same-session child → `move` op; else detach from the old parent, then `insert` op | S |
| `Insert(i int, child *Node) *Node` | `insert(&self, i: usize, child: impl Into<Node>) -> Node` | index clamped to `0..=len`; panics "caution: cannot add a node under itself" | S |
| `Kids(kids ...*Node) *Node` | `kids<N: Into<Node>>(&self, kids: impl IntoIterator<Item = N>) -> Node` | returns self | S |
| `SetKids(want ...*Node) *Node` | `set_kids<N: Into<Node>>(&self, want: impl IntoIterator<Item = N>) -> Node` | the Go minimal-move LIS algorithm, identical op sequence; panics on duplicates | S |
| `Remove()` | `remove(&self)` | | S |
| `Clear() *Node` | `clear(&self) -> Node` | removes all kids | S |
| `Parent() *Node` | `parent(&self) -> Option<Node>` | | S |
| `Children() []*Node` | `children(&self) -> Vec<Node>` | a copy | S |
| `Type() wire.Type` | `node_type(&self) -> wire::Type` | compare with `wire::Type::Label` and so on | P (wire) |
| `Prop(k string) any` | `prop(&self, k: &str) -> serde_json::Value` | `Value::Null` when absent (Go `nil`). Also typed getters: `prop_str(k) -> Option<String>`, `prop_f64(k) -> Option<f64>` (strict: floats only, like `.(float64)`), `prop_i64(k) -> Option<i64>` (ints only, like `.(int)`), `prop_bool(k) -> Option<bool>`, `prop_strings(k) -> Option<Vec<String>>`, `spans() -> Option<Vec<Span>>` (Go `Prop("spans").([]Span)`) | S |
| `PropKeys() []string` | `prop_keys(&self) -> Vec<String>` | sorted | S |
| `SetProp(k string, v any) *Node` | `set_prop(&self, k: &str, v: impl Into<serde_json::Value>) -> Node` | ints stay ints and floats stay floats | S |
| (none) | `id(&self) -> i32` | wire id, 0 while detached (Go-internal `n.id`, exposed for tests) | S |
| (none) | `session(&self) -> Option<Session>` | the attached session | S |

### 3.2 Layout and box

| Go | Rust | Prop / notes | St |
|---|---|---|---|
| `Anchor(a A)` | `anchor(a: A)` | `anchors` | S |
| `Frame(x, y, w, h float64)` | `frame(x, y, w, h: f64)` | `frame` = `[x,y,w,h]` | S |
| `Dock(side Dock)` | `dock(side: Dock)` | `dock` | S |
| `W(w float64)` / `H(h float64)` | `w(w: f64)` / `h(h: f64)` | `width` / `height` | S |
| `Fill(weight float64)` | `fill(weight: f64)` | `stack` = `{kind:"fill",weight}` | S |
| `Fixed(px float64)` | `fixed(px: f64)` | `stack` = `{kind:"fixed",px}` | S |
| `Pad(p float64)` | `pad(p: f64)` | `padding` | S |
| `Gap(g float64)` | `gap(g: f64)` | `spacing` | S |
| `DockGap(g float64)` | `dock_gap(g: f64)` | `gap` | S |
| `ColGap(g)` / `RowGap(g)` | `col_gap(g: f64)` / `row_gap(g: f64)` | | S |
| `Align(a Align)` | `align(a: Align)` | | S |
| `InsetBottom(v)` | `inset_bottom(v: f64)` | | S |
| `StickBottom()` | `stick_bottom()` | | S |
| `Span(cols int)` | `span(cols: i32)` | grid column span | S |
| `SetColumns(cols []GridCol)` | `set_columns(cols: impl IntoIterator<Item = GridCol>)` | | S |
| `Clips()` | `clips()` | | S |
| `CardSize(w, h float64)` | `card_size(w: f64, h: f64)` | | S |
| `SplitPos(px)` / `SplitPinEnd()` / `SplitMin(a, b)` | `split_pos(px: f64)` / `split_pin_end()` / `split_min(first: f64, second: f64)` | | S |
| `WindowDrag()` | `window_drag()` | | S |

### 3.3 Look

| Go | Rust | Notes | St |
|---|---|---|---|
| `Bg(c string)` | `bg(c: impl Into<String>)` | | S |
| `Color(c string)` / `SetColor(c)` | `color(c)` / `set_color(c)` | both set `color` | S |
| `Border(c string, width float64)` | `border(c: impl Into<String>, width: f64)` | | S |
| `Radius(r)` | `radius(r: f64)` | | S |
| `RadiusCorners(tl, tr, br, bl)` | `radius_corners(tl, tr, br, bl: f64)` | | S |
| `Shadow(blur, dx, dy float64, c string)` | `shadow(blur: f64, dx: f64, dy: f64, c: impl Into<String>)` | | S |
| `HoverFill(c string)` | `hover_fill(c)` | | S |
| `Effect(fx FX)` / `ClearEffect()` | `effect(fx: FX)` / `clear_effect()` | `clear_effect` stores `effect: null` (key kept, as in Go) | S |
| `SetUniforms(u map[string]float64)` | `set_uniforms<K: Into<String>>(u: impl IntoIterator<Item = (K, f64)>)` | merges into the local prop, sends only the delta, never deduplicated | S |
| `SetUniform(k string, v float64)` | `set_uniform(k: impl Into<String>, v: f64)` | | S |
| `NoFade()` | `no_fade()` | | S |
| `FadeIn(d)` / `FadeOut(d)` / `SlideIn(d)` / `SlideOut(d)` | `fade_in(d: Duration)` / `fade_out` / `slide_in` / `slide_out` | integer milliseconds (truncated, as `d.Milliseconds()`) | S |
| `MouseCursor(c MouseCursor)` | `mouse_cursor(c: MouseCursor)` | | S |
| `Sound(token string)` | `sound(token)` | | S |
| `Tip(s string)` | `tip(s)` | | S |
| `Fit(mode Fit)` / `Alt(s)` / `SetSrc(s)` | `fit(mode: Fit)` / `alt(s)` / `set_src(s)` | | S |

### 3.4 Text

| Go | Rust | St |
|---|---|---|
| `FontSize(s float64)` | `font_size(s: f64)` (prop `size`) | S |
| `Weight(w int)` | `weight(w: i32)` (an int on the wire) | S |
| `Italic()` / `Mono()` / `Font(family)` | `italic()` / `mono()` / `font(family)` | S |
| `Wrap()` / `SingleLine()` / `Selectable()` / `Sensitive()` / `ClickThrough()` | `wrap()` / `single_line()` / `selectable()` / `sensitive()` / `click_through()` | S |
| `Primary()` / `Default()` | `primary()` / `default_()` (`default` isn't reserved, but `default_` avoids confusion with `Default::default`) | S |
| `SetText(s)` / `SetLabel(s)` / `Placeholder(s)` | `set_text(s)` / `set_label(s)` / `placeholder(s)` | S |
| `SetSpans(spans ...Span)` | `set_spans(spans: impl IntoIterator<Item = Span>)` | S |
| `SetChecked(b)` / `SetDisabled(b)` | `set_checked(b: bool)` / `set_disabled(b: bool)` | S |
| `SetValue(s string)` | `set_value(s)` | S |
| `SetValueNow(v string)` | `set_value_now(v)` (`value` cmd) | S |
| `ClearValue()` | `clear_value()` (`clear` cmd) | S |
| `SetProgress(v float64)` / `Step(s float64)` | `set_progress(v: f64)` / `step(s: f64)` | S |
| `Rows(n int)` / `MaxRows(n int)` / `EnterSends()` | `rows(n: i32)` / `max_rows(n: i32)` / `enter_sends()` | S |
| `NavKeys(on bool)` | `nav_keys(on: bool)` | S |
| `Debounce(d time.Duration)` | `debounce(d: Duration)` (float milliseconds) | S |

Client-owned props (`checked`, `value`, `selected`, `selectedKey`, `sortKey`, `sortDir`, `pos`)
are always re-sent, even when equal to the last value, as in Go's `clientOwned`. All other props skip
the op when the new value equals the old one and both are scalars (string, bool or number of the same
int-or-float kind). Arrays, objects and null are always re-sent.

### 3.5 Commands

| Go | Rust | Notes | St |
|---|---|---|---|
| `Focus() *Node` | `focus()` | deferred until attach, then a `focus` cmd at flush | S |
| `Bounds(fn func(x, y, w, h float64))` | `bounds(&self, f: impl FnOnce(f64, f64, f64, f64) + 'static)` | returns `()`; one-shot | S |
| `Reveal() *Node` | `reveal()` | | S |

### 3.6 Events

| Go | Rust callback type | St |
|---|---|---|
| `OnClick(fn func())` | `on_click(f: impl Fn() + 'static)` | S |
| `OnSpanClick(fn func(action string))` | `on_span_click(f: impl Fn(&str))` | S |
| `OnToggle(fn func(bool))` | `on_toggle(f: impl Fn(bool))` | S |
| `OnInput(fn func(string))` | `on_input(f: impl Fn(&str))` | S |
| `OnCommit(fn func(string))` | `on_commit(f: impl Fn(&str))` | S |
| `OnSubmit(fn func(string))` | `on_submit(f: impl Fn(&str))` | S |
| `OnNav(fn func(dir int))` | `on_nav(f: impl Fn(i32))` | S |
| `OnHeight(fn func(h float64))` | `on_height(f: impl Fn(f64))` | S |
| `OnTab(fn func(shift bool, value string, caret int) bool)` | `on_tab(f: impl Fn(bool, &str, i32) -> bool)` (false → `tabOut` cmd) | S |
| `OnLargePaste(fn func(text string) string)` | `on_large_paste(f: impl Fn(&str) -> String)` (non-empty → `insert` cmd) | S |
| `OnSelect(fn func(index int))` | `on_select(f: impl Fn(i32))` | S |
| `OnDismiss(fn func())` | `on_dismiss(f: impl Fn())` | S |
| `OnSplitResize(fn func(pos float64))` | `on_split_resize(f: impl Fn(f64))` | S |
| `OnSlide(fn)` / `OnSlideEnd(fn)` | `on_slide(f: impl Fn(f64))` / `on_slide_end(f: impl Fn(f64))` | S |
| `OnPick(fn func(x, y float64, target *Node))` | `on_pick(f: impl Fn(f64, f64, Option<Node>))` | S |
| `OnDragTo(fn func(x, y float64))` / `OnDrop` | `on_drag_to(f: impl Fn(f64, f64))` / `on_drop(…)` | S |
| `OnWheel(fn func(x, y, dx, dy float64))` | `on_wheel(f: impl Fn(f64, f64, f64, f64))` | S |
| `OnRightPick` / `OnRightDragTo` / `OnRightDrop` | `on_right_pick` / `on_right_drag_to` / `on_right_drop` (`impl Fn(f64, f64)`) | S |
| `Context(items ...ContextItem)` | `context(items: impl IntoIterator<Item = ContextItem>)` | S |
| `PopMenu(items ...ContextItem)` | `pop_menu(items: impl IntoIterator<Item = ContextItem>)` | S |
| `SelectionContext(items ...SelectionItem)` | `selection_context(items: impl IntoIterator<Item = SelectionItem>)` | S |

All `impl Fn…` callbacks above also carry `+ 'static`.

### 3.7 Table and tree

| Go | Rust | St |
|---|---|---|
| `RowsFunc(fn func(start, end int) [][]string)` | `rows_func(f: impl Fn(i32, i32) -> Vec<Vec<String>> + 'static)` | S |
| `SetRowCount(c int)` / `RefreshRows()` | `set_row_count(c: i32)` / `refresh_rows()` | S |
| `RowHeight(h)` / `RowKey(col int)` | `row_height(h: f64)` / `row_key(col: i32)` | S |
| `SetSelected(row int)` / `SetSelectedKey(key)` | `set_selected(row: i32)` / `set_selected_key(key)` | S |
| `SortBy(key string, dir SortDir)` | `sort_by(key, dir: SortDir)` | S |
| `OnSort(fn(key string, asc bool))` | `on_sort(f: impl Fn(&str, bool))` | S |
| `OnRowSelect(fn(row int))` / `OnRowSelectKey(fn(key string, row int))` | `on_row_select(f: impl Fn(i32))` / `on_row_select_key(f: impl Fn(&str, i32))` | S |
| `OnRowActivate` / `OnRowActivateKey` | `on_row_activate(f: impl Fn(i32))` / `on_row_activate_key(f: impl Fn(&str, i32))` | S |
| `OnColResize(fn(key string, width float64))` | `on_col_resize(f: impl Fn(&str, f64))` | S |
| `OnCellActivate(fn(row int, key, col, value string))` | `on_cell_activate(f: impl Fn(i32, &str, &str, &str))` | S |
| `SetTreeItems(items []TreeItem)` | `set_tree_items(items: Vec<TreeItem>)` | S |
| `Expand(keys ...string)` / `Collapse(keys ...string)` | `expand<S: AsRef<str>>(keys: impl IntoIterator<Item = S>)` / `collapse(..)` | S |
| `OnRowToggle(fn(key string, expanded bool))` | `on_row_toggle(f: impl Fn(&str, bool))` | S |

### 3.8 Terminal grid

| Go | Rust | St |
|---|---|---|
| `OnTermInput(fn func(TermInput))` | `on_term_input(f: impl Fn(&TermInput))` | S |
| `OnTermMouse(fn func(TermMouse))` | `on_term_mouse(f: impl Fn(&TermMouse))` | S |
| `OnTermFocus(fn func(bool))` | `on_term_focus(f: impl Fn(bool))` | S |
| `OnGridSize(fn func(cols, rows int))` | `on_grid_size(f: impl Fn(i32, i32))` | S |
| `TermColors(fg, bg string)` | `term_colors(fg, bg)` (one `set` op holding both keys) | S |
| `SetTermLines(lines map[int][]TermRun)` | `set_term_lines(lines: impl IntoIterator<Item = (i32, Vec<TermRun>)>)` (props `l<y>`, one op) | S |
| `SetTermCursor(c TermCursor)` | `set_term_cursor(c: TermCursor)` | S |

---------------------------------------------------------------------------------------------------

## 4. `Session`

```rust
#[derive(Clone)] pub struct Session(Rc<SessionInner>);   // !Send; lives on the session thread
#[derive(Clone)] pub struct SessionHandle(Arc<…>);        // Send + Sync
#[derive(Clone)] pub struct Pinned<T: 'static>(…);        // Send + Sync, value stays on the session thread
pub type MountFunc = Arc<dyn Fn(&Session) -> Node + Send + Sync>;
```
Functions that take a mount accept `impl Fn(&Session) -> Node + Send + Sync + 'static` (or a
`MountFunc`). Go's `MountFunc` returning `nil` maps to a panic inside mount, which shows the crash tree.

### 4.1 Threading and lifecycle

| Go | Rust | Notes | St |
|---|---|---|---|
| `(s) Update(fn func())` (any goroutine) | `Session::update(&self, f: impl FnOnce() + 'static)` on the session thread; `SessionHandle::update(&self, f: impl FnOnce(&Session) + Send + 'static)` from any thread; `Pinned<T>::update(&self, f: impl FnOnce(&T) + Send + 'static)` | see 0.3 | S |
| (none) | `Session::handle(&self) -> SessionHandle` | | S |
| (none) | `Session::pin<T: 'static>(&self, v: T) -> Pinned<T>`; `Pinned::handle() -> SessionHandle` | | S |
| `(s) Done() <-chan struct{}` | `done(&self) -> Done` on both `Session` and `SessionHandle`. `Done: Clone + Send + Sync` with `is_done()`, `wait()`, `wait_timeout(d) -> bool`, and `receiver() -> std::sync::mpsc::Receiver<()>`, which disconnects when the session ends, so `recv_timeout` can wait on it in a loop | P |
| `(s) Close()` | `close(&self)` on `Session` and `SessionHandle` | idempotent | S |
| `(s) Viewport() (w, h float64)` | `viewport(&self) -> (f64, f64)` on both | | S |
| `(s) OnResize(fn func(w, h float64))` | `on_resize(f: impl Fn(f64, f64) + 'static)` | | S |
| `(s) SetRoot(root *Node)` | `set_root(&self, root: Node)` | renumbers, remounts | S |
| `(s) Identity() any` | `identity(&self) -> &serde_json::Value` | the value `Options::authorize` returned, or `Null` | S |
| `(s) Request() *http.Request` | `request(&self) -> Option<Arc<http::Request>>` | the upgrade request; `None` in native mode | P |

### 4.2 Look, resources, sound

| Go | Rust | St |
|---|---|---|
| `SetTheme(tokens map[string]string)` | `set_theme<K: Into<String>, V: Into<String>>(tokens: impl IntoIterator<Item = (K, V)>)` | S |
| `SetMetrics(tokens map[string]float64)` | `set_metrics<K: Into<String>>(tokens: impl IntoIterator<Item = (K, f64)>)` | S |
| `SetTitle(title string)` | `set_title(title)` | S |
| `SetMotion(m Motion)` | `set_motion(m: Motion)` | S |
| `Preload(srcs ...string)` | `preload<S: Into<String>>(srcs: impl IntoIterator<Item = S>)` | S |
| `AddFont(family string, srcs ...string)` | `add_font(family, srcs: impl IntoIterator<Item = S>)` | S |
| `AddFontData(family string, data ...[]byte)` | `add_font_data(family, data: impl IntoIterator<Item = Vec<u8>>)` (served at `/fonts/<sha256>`) | S |
| `SetFonts(ui, mono string, fallback ...string)` | `set_fonts(ui, mono, fallback: impl IntoIterator<Item = S>)` | S |
| `SetSounds(tokens map[string]string)` | `set_sounds(tokens: impl IntoIterator<Item = (K, V)>)` | S |
| `PreloadSounds(srcs ...string)` | `preload_sounds(srcs)` | S |
| `Play(src)` / `Loop(src)` / `Stop(src)` / `StopAll()` | `play(src)` / `loop_(src)` (`loop` is a keyword) / `stop(src)` / `stop_all()` | S |
| `MeasureText(str string, size float64, opts TextOpts) (w, h float64)` | `measure_text(&self, s: &str, size: f64, opts: &TextOpts) -> (f64, f64)` | S |

### 4.3 Window, menus, keys, system

| Go | Rust | St |
|---|---|---|
| `SetMenu(menus ...Menu)` | `set_menu(menus: impl IntoIterator<Item = Menu>)` | S |
| `SetStatusItem(si *StatusItem)` | `set_status_item(si: Option<StatusItem>)` | S |
| `HideWindow()` / `ShowWindow()` / `Quit()` | `hide_window()` / `show_window()` / `quit()` | S |
| `OnCloseRequest(fn func() bool)` | `on_close_request(f: impl Fn() -> bool + 'static)` | S |
| `OnKey(combo string, fn func()) (remove func())` | `on_key(combo: &str, f: impl Fn() + 'static) -> KeyRemover`; `KeyRemover: Clone` with `remove(&self)` (idempotent). Panics on a bad combo, as in Go | S |
| `OnAux(fn func(button int))` | `on_aux(f: impl Fn(i32))` | S |
| `OnFullscreen(fn func(on bool))` / `Fullscreen() bool` | `on_fullscreen(f: impl Fn(bool))` / `fullscreen() -> bool` | S |
| `OnFocus(fn func(bool))` / `Focused() bool` | `on_focus(f: impl Fn(bool))` / `focused() -> bool` (also on `SessionHandle`) | S |
| `OnVisible(fn func(bool))` / `Visible() bool` | `on_visible(f: impl Fn(bool))` / `visible() -> bool` (also on `SessionHandle`) | S |
| `OnIdle(after time.Duration, fn func(idle bool))` | `on_idle(after: Duration, f: impl Fn(bool) + 'static)`; `clear_idle()` = Go `OnIdle(_, nil)` | S |
| `OnFileDrop(fn func(files []File, x, y float64))` | `on_file_drop(f: impl Fn(Vec<File>, f64, f64) + 'static)` | S |
| `OnFileDrag(fn func(over bool))` | `on_file_drag(f: impl Fn(bool))` | S |
| `SaveFile(name string, data []byte)` | `save_file(name, data: &[u8])` | S |
| `WriteClipboard(text string)` | `write_clipboard(text)` | S |
| `ReadClipboard(fn func(text string))` | `read_clipboard(f: impl FnOnce(String) + 'static)` | S |
| `OpenURL(url string)` | `open_url(url)` | S |
| `Notify(title, body string)` | `notify(title, body)` | S |
| `OpenDialog(d FileDialog, fn func(paths []string, err error))` | `open_dialog(d: FileDialog, f: impl FnOnce(Result<Vec<String>, Error>) + 'static)` | S |
| `SaveDialog(d FileDialog, fn func(path string, err error))` | `save_dialog(d: FileDialog, f: impl FnOnce(Result<String, Error>) + 'static)` | S |
| `SetBadge(text string)` | `set_badge(text)` | S |
| `SetCookie(c *http.Cookie)` | `set_cookie(c: &http::Cookie)` | S |
| `ReducedMotion() bool` | `reduced_motion() -> bool` | S |
| `ColorScheme() ColorScheme` / `OnColorScheme(fn)` | `color_scheme() -> ColorScheme` / `on_color_scheme(f: impl Fn(ColorScheme))` | S |

---------------------------------------------------------------------------------------------------

## 5. Serving (`Serve*`, `Options`, HTTP)

Go relies on `net/http` and the global `DefaultServeMux`. Rust has no standard HTTP server, so
`caution::http` is a small, synchronous HTTP/1.1 server that has the same global-mux semantics, with
WebSocket upgrades via tungstenite and TLS via rustls.

| Go | Rust | Notes | St |
|---|---|---|---|
| `type Options struct{ Authorize func(*http.Request) (any, error); AllowedOrigins []string; TLSCert, TLSKey string; Instance string; ResumeGrace time.Duration; MaxDropBytes int64 }` | `#[derive(Clone, Default)] pub struct Options { pub authorize: Option<Arc<dyn Fn(&http::Request) -> Result<serde_json::Value, String> + Send + Sync>>, pub allowed_origins: Vec<String>, pub tls_cert: String, pub tls_key: String, pub instance: String, pub resume_grace: Duration, pub max_drop_bytes: i64 }` | zero → 60s grace / 32 MiB, as in Go. `Options::authorize_with(f)` helper | S |
| `Serve(addr string, mount MountFunc) error` | `serve(addr: &str, mount) -> Result<(), Error>` | blocks | S |
| `ServeOpts(addr string, mount MountFunc, opts Options) error` | `serve_opts(addr: &str, mount, opts: Options) -> Result<(), Error>` | supports `unix:/path`; TLS when both cert and key are set | S |
| `ServeListener(l net.Listener, mount MountFunc, opts Options) error` | `serve_listener(l: impl Into<Listener>, mount, opts: Options) -> Result<(), Error>`; `pub enum Listener { Tcp(TcpListener), Unix(UnixListener) }` with `From` impls | serves `/ws`, `/fonts/*`, then the default mux, like Go's `defaultHandler` | S |
| `Handler(mount MountFunc, opts Options) http.Handler` | `handler(mount, opts) -> http::Handler` | its own mux (`/`, `/app.js`, `/term.wasm`, `/fonts/{hash}`, `/ws`) | P |
| `ServeClient()` | `serve_client()` | registers `/`, `/app.js`, `/term.wasm` on the default mux | S |
| `ServeTerminal()` | `serve_terminal()` | `/app.js`, `/term.wasm` | S |
| `ServeWasm()` / `ServeHostPage()` | `serve_wasm()` / `serve_host_page()` | | S |
| `ServeAssets(prefix, dir string)` | `serve_assets(prefix: &str, dir: impl Into<PathBuf>)` | | S |
| `HostPage(w http.ResponseWriter, r *http.Request)` | `host_page(r: &http::Request, w: &mut http::Response)` | 404 unless the path is `/` | S |
| `ResumeInstance(r *http.Request) string` | `resume_instance(r: &http::Request) -> String` | | S |
| (none) | `serve_conn(conn: Box<dyn Conn>, mount, opts: &Options, query: &str)` | runs a session over an already-open message connection (used by `native::run` and tests) | P |
| (none) | `pub trait Conn: Send + Sync { fn read_message(&self) -> io::Result<Vec<u8>>; fn write_message(&self, data: &[u8]) -> io::Result<()>; fn close(&self); }` | the same shape as Go `proto.Conn`, but `&self` so one reader thread and the session thread can share it | P |

### 5.1 `caution::http` (stand-in for the parts of `net/http` Switchboard uses)

| Go | Rust | St |
|---|---|---|
| `*http.Request` | `pub struct Request { pub method: String, pub path: String, pub raw_query: String, pub headers: Vec<(String, String)>, pub remote_addr: String, pub tls: bool }` + `query(&self, k) -> Option<String>` (Go `URL.Query().Get`, but `None` when missing), `header(&self, k) -> Option<&str>` (case-insensitive), `cookie(&self, name) -> Option<Cookie>` | P |
| `http.ResponseWriter` | `pub struct Response` with `set_status(u16)`, `set_header(k, v)`, `add_header(k, v)`, `write(&[u8])`, `status()`, `body()` (buffered) | P |
| `http.Handler` / `HandlerFunc` | `pub type Handler = Arc<dyn Fn(&Request, &mut Response) + Send + Sync>` | P |
| `http.HandleFunc(pattern, fn)` / `http.Handle` | `http::handle_func(pattern: &str, f: impl Fn(&Request, &mut Response) + Send + Sync + 'static)` / `http::handle(pattern, Handler)` | Go 1.21 `ServeMux` rules: a trailing `/` matches the subtree, longest match wins, and later registration of the same pattern panics | P |
| `http.Cookie` | `#[derive(Clone, Default)] pub struct Cookie { pub name, pub value, pub path, pub domain: String, pub expires: Option<SystemTime>, pub max_age: i32, pub secure: bool, pub http_only: bool, pub same_site: SameSite }`, `pub enum SameSite { Default, Lax, Strict, None }`, `Cookie::to_header_string()` = Go `Cookie.String()` | P |
| `http.SetCookie(w, c)` / `http.Redirect(w, r, url, code)` / `http.Error(w, msg, code)` / `http.NotFound(w, r)` | `w.set_cookie(&Cookie)` / `w.redirect(url, code)` / `w.error(msg, code)` / `w.not_found()` | P |
| `http.StatusFound`, `StatusUnauthorized`, … | `http::STATUS_FOUND: u16`, `STATUS_UNAUTHORIZED`, `STATUS_NOT_FOUND`, … | P |

### 5.2 Measuring text

| Go | Rust | St |
|---|---|---|
| `MeasureText(s string, size float64, opts TextOpts) (w, h float64)` | `pub fn measure_text(s: &str, size: f64, opts: &TextOpts) -> (f64, f64)` | S (thread-safe, global shaper behind a `Mutex`, DPR 2, ceil'd) |

### 5.3 Logging
Go uses zerolog with `CLOG_VERBOSE` (`v` = debug, `vv` = trace, else info). Rust logs through the
`log` crate facade with the same messages and levels. On first use the SDK calls
`log::set_max_level` from `CLOG_VERBOSE`; the app installs its own logger. **P**

---------------------------------------------------------------------------------------------------

## 6. `caution::native` (Go `caution/native`)

| Go | Rust | Notes | St |
|---|---|---|---|
| `native.InBundle() bool` | `native::in_bundle() -> bool` | path contains `.app/Contents/MacOS/` | S |
| `native.Options{ Title string; W, H int; Serve caution.Options; MaxFPS int; AppID string; CustomTitlebar bool; TitlebarStyle string; Fullscreen, HideCursor, ExitOnInput, Maximized bool; OnWindow func(w, h int, maximized bool); Shot string; SettleMs float64; Clicks string }` | `#[derive(Clone, Default)] pub struct Options { pub title: String, pub w: i32, pub h: i32, pub serve: caution::Options, pub max_fps: i32, pub in_window_menu: bool, pub menu_auto_hide: bool, pub app_id: String, pub custom_titlebar: bool, pub titlebar_style: String, pub fullscreen: bool, pub hide_cursor: bool, pub exit_on_input: bool, pub maximized: bool, pub on_window: Option<Arc<dyn Fn(i32, i32, bool) + Send + Sync>>, pub shot: String, pub settle_ms: f64, pub clicks: String, pub frames: usize, pub frame_ms: f64 }` | | S |
| `native.Run(mount caution.MountFunc, o Options) error` | `native::run(mount: impl Fn(&Session) -> Node + Send + Sync + 'static, o: Options) -> Result<(), Error>` | **Call it on the main thread** (macOS/winit) in window mode; headless 2× `shot` mode runs on any thread. Blocks until the window closes (or shot finishes). The session runs on a background thread over `mem_pair()`, wired to `caution_client::run_conn`, and is joined cleanly before returning | S |

---------------------------------------------------------------------------------------------------

## 7. Deep modules (re-exports)

These are owned by other workers. `caution` re-exports them so the core team depends on `caution`
only. The names below are the Go names that Switchboard uses, mapped to the Rust names this file
expects. The owning crate is authoritative; NEEDS.md tracks any gaps.

| Go import / symbol | Rust path | Used for | St |
|---|---|---|---|
| `caution/wire` | `caution::wire` (= `caution_wire`) | | P |
| `wire.Type`, `wire.Label`, `wire.Panel`, `wire.Button`, `wire.HStack`, `wire.VStack`, `wire.Grid`, `wire.Glass`, `wire.RichText`, `wire.Scroll`, `wire.Progress` | `wire::Type` (`Copy + Eq + Hash + Debug`, `as_str()`), with variants or consts `wire::Type::Label`, … | comparing `node_type()` | P |
| `wire.Combo(spec string) (string, error)` | `wire::combo(spec: &str) -> Result<String, String>` (or the wire crate's error type) | key-combo normalisation | P |
| `caution/terminal/gfx` | `caution::gfx` (= `caution_gfx`) | | P |
| `gfx.FontOpts{Family string; Weight int; Italic, Mono bool}` | `gfx::FontOpts { family, weight, italic, mono, .. }` (`Default`) | | P |
| `gfx.Font`, `gfx.NewFont(size float32, opts FontOpts) Font` | `gfx::Font`, `gfx::Font::new(size: f32, opts: FontOpts)` (or `gfx::new_font`) | | P |
| `gfx.DisplayList` | `gfx::DisplayList` (`Default`) | open_test frame build | P |
| `caution/terminal/text` | `caution::text` (= `caution_text`) | Switchboard measure.go | P |
| `text.NewRegistry()`, `(*Registry).Add(family, ff)`, `.SetDefaults(ui, mono, fallback)` | `text::Registry::new()`, `.add(family, ff)`, `.set_defaults(ui, mono, fallback)` | | P |
| `text.ParseFont(b []byte) (*FontFace, error)` | `text::parse_font(b) -> Result<FontFace, _>` | | P |
| `text.NewShaper(reg)`, `(*Shaper).Shape(f gfx.Font, dpr float32, s string) *Run`, `Run.Width/Ascent/Descent` | `text::Shaper::new(reg)`, `.shape(&f, dpr: f32, s) -> Run` (`Run { width, ascent, descent: f32, .. }`) | | P |
| `caution/terminal/gpu/gputest` | `caution::testing::gputest` (feature `testing`) | `gputest.New()` → `gputest::new()` | P |
| `caution/terminal/render` | `caution::testing::render` | `render.New(dev)` → `render::Renderer::new(dev)`, `.shaper`, `.fonts` | P |
| `caution/terminal/proto` | `caution::testing::proto` | `proto.NewSession(u, proto.Config{URL, ViewSize, Wake, Fonts, Dial})`, `(*Session).Pump()`, `proto.Conn` | P |
| `caution/terminal/ui` | `caution::testing::ui` | `ui.New()`, `UI.Measure`, `UI.BuildFrame(&mut DisplayList, w, h)` | P |
| `cterm/term` | not re-exported; use the `caution-term` crate directly | | P |

---------------------------------------------------------------------------------------------------

## 8. Porting cheatsheet (Switchboard idioms)

```go
// Go
title := caution.Label("Sessions").FontSize(13).Weight(600).Color("$ink")
row := caution.HStack().Gap(8).Align(caution.AlignCenter).Kids(icon, title, caution.Panel().Fill(1))
btn := caution.Button("Open").Primary().OnClick(func() { title.SetText("opened") })
dlg.Add(caution.Label("x").Anchor(caution.A{Left: caution.Px(20), Top: caution.Px(14)}))
go func() { data := load(); v.s.Update(func() { v.show(data) }) }()
```
```rust
// Rust
let title = label("Sessions").font_size(13.0).weight(600).color("$ink");
let row = hstack().gap(8.0).align(Align::Center).kids([icon.clone(), title.clone(), panel().fill(1.0)]);
let btn = button("Open").primary().on_click({ let title = title.clone(); move || { title.set_text("opened"); } });
dlg.add(label("x").anchor(A { left: px(20.0), top: px(14.0), ..A::default() }));   // or A::new().left(20.0).top(14.0)
let pv = s.pin(v.clone());                         // v: Rc<RefCell<View>>
std::thread::spawn(move || { let data = load(); pv.update(move |v| v.borrow_mut().show(data)); });
```

---------------------------------------------------------------------------------------------------

## Changelog
- v1 (initial): the full mapping above.
- v1.1 (additive, with the first implementation):
  - Corrections: `set_term_lines` writes props `line:<y>` (wire `PROP_LINE_PREFIX`), not `l<y>`.
    `wire::Type` is `Clone + Eq + Hash` but not `Copy`, so `node_type()` returns a clone.
  - `Node::downgrade() -> WeakNode` and `WeakNode::upgrade() -> Option<Node>`. Use these in
    handlers that capture their own node: an `Rc` cycle (node → handler → node) is never freed
    while the session lives, although session teardown clears every handler in the tree.
  - Test helpers on `Session` (S): `Session::headless(root)` (Go `liveSession`), `ops_json()`
    (Go `json.Marshal(s.ops)`), `take_ops_json()`, `run_pending()` (runs queued updates),
    `inject(json_msg)` (dispatches a client message), `node_count()`, `node_by_id(id)`, `root()`.
  - `SessionHandle::is_done()`.
  - `caution::mem_pair() -> (MemConn, MemConn)`: an in-process `Conn` pair (P).
  - `handler(mount, opts)` returns `AppHandler { pub mux: http::Mux, .. }`, served with
    `serve_handler(listener, AppHandler)`, instead of an `http::Handler` (P). `http::Mux`
    (`new`, `handle`, `handle_func`, `lookup`, `serve`) and `http::serve_default(&Request, &mut Response)`.
  - `http::Request` has `body: Vec<u8>`, `has_query(k)` and `host()`. `http::Response`
    has `header(k)` and `headers()`.
  - `MouseKind::as_str()` / `MouseKind::parse(s)`.
  - v1.2:
    - Wired real `caution-text` shaping into `measure_text` / `Session::measure_text` (removed metric estimate).
    - Routed `/`, `/app.js`, `/term.wasm` through `caution_web::assets()`; exported `bundle_hash()`; added HTTP `HEAD` support.
    - Added `in_window_menu: bool`, `menu_auto_hide: bool`, `frames: usize`, and `frame_ms: f64` to `native::Options`.
    - Enabled `client` feature by default and wired `native::run` end-to-end to `caution_client::run_conn` over `mem_pair()` (window mode + headless 2× `shot` mode), joining the background session thread cleanly on exit.
  - v1.3:
    - Implemented rustls TLS serving in `serve_opts`, `serve_listener`, and `serve_handler` (HTTPS + WSS `/ws`, `req.tls = true`, PEM validation, rejecting partial `tls_cert`/`tls_key`, and rejecting plain HTTP on TLS listeners with Go's `400 Bad Request`).
    - Wired `caution_client::Options::fetch` in `native::run` to an in-process fetcher serving `/fonts/<sha256>` and `http::serve_default` routes (`serve_assets`, `http::handle*`).
