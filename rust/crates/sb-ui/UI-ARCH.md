# sb-ui Architecture (`UI-ARCH.md`)

Owner of `lib.rs` and `view.rs`: **ui-shell**.
Sibling workers: **ui-focus**, **ui-wall**, **ui-settings**, **ui-panels**.
See `SB-PLAN.md` at the repo root for exact module ownership.

All 38 modules from the UI row of `SB-PLAN.md` are pre-declared as `pub mod` in `src/lib.rs` with empty stub files. **Never edit `lib.rs`, `view.rs`, or another worker's module.**

---

## 1. Threading model (`caution` + `sb-core`)

`caution::Node` and `caution::Session` are `!Send` (`Rc<RefCell<...>>` inside). Each window/session runs on its own OS thread (the *session thread*). `Arc<Hub>` and `Arc<Agent>` are `Send + Sync`.

- `View` lives on the session thread inside `ViewRef = Rc<RefCell<View>>`.
- `View` keeps `me: Weak<RefCell<View>>` and `pinned: Option<Pinned<ViewRef>>` (from `Session::pin`).
- **Node event callbacks** (`on_click`, `on_pick`, `on_input`, …) run on the session thread. Use `v.cb(|v| ...)` or clone `v.weak()` (never strong `Rc` inside a node owned by `View`, to avoid reference cycles):
  ```rust
  button("Open").on_click(v.cb(|v| v.open_settings()));
  ```
- **Background threads / Hub calls / timers**: capture `let hub = v.hub.clone();` and `let Some(pv) = v.pinned() else { return };` (which is `Send + Sync + Clone`), spawn a thread, do blocking work on `Hub`/`Agent`, then hop back onto the session thread:
  ```rust
  let hub = v.hub.clone();
  let Some(pv) = v.pinned() else { return };
  std::thread::spawn(move || {
      let data = hub.agents();
      pv.update(move |v| v.borrow_mut().refresh(data));
  });
  ```
- **Hub → View push events**: `ViewBridge` implements `sb_core::traits::ViewSink` (`Send + Sync`), snapshots `Agent` data on the caller's thread, and posts the UI update through `Pinned<ViewRef>::update`.
- **Deferred session-thread timers**: use `v.after(dur, move |v| ...)` (or `v.later()` when passing a `LaterFn` into `StateMark::new`). Both are no-ops (`None`) in detached unit tests where `v.s` is `None`.

---

## 2. How a sibling module hooks into `View`

### Adding methods to `View`
Because every UI module lives in the same `sb-ui` crate, any worker can write inherent `impl View` blocks in its own module — no edits to `view.rs` needed:

```rust
// crates/sb-ui/src/wall.rs
use crate::view::View;

impl View {
    pub fn build_wall(&mut self) -> caution::Node { ... }
    pub fn layout_wall(&mut self) { ... }
}
```

### Storing module-owned state on `View`
`View` already has every field from Go's `View` struct:
- Shared small structs (`WallSlot`, `Section`, `GoalChip`, `FilterSlot`, `OpSlot`, `FlagRow`, `TileFlag`, `SessionKey`, `Spend`, `ArchRow`, `PrDialog`, `GoalRecap`, `ChipKey`, `LimitGauge`, `LimitGroup`, `UpdateRun`) and all `Node` fields live directly on `View` as `pub`.
- Subsystem-owned structs (`FocusView`, `Tile`, `NewBar`, `SettingsView`, `Tray`, `BarPicker`, `SessionTerm`, `IdleFx`, `Tour`) are stored in `ModuleSlot` (`v.focus`, `v.bar`, `v.settings`, `v.cmd_tray`, `v.bar_pick`, `v.idle`, `v.tour`) or `ModuleMap<u64>` (`v.tiles`, `v.terms`, keyed by `Agent::uid`):
  ```rust
  // Store in focus.rs:
  let f = v.focus.set(FocusView::new(v, a));
  // Retrieve later without holding &mut View across a nested View borrow:
  if let Some(f) = v.focus.get::<FocusView>() {
      f.borrow_mut().update(v, snap);
  }
  // Clear:
  v.focus.clear();
  ```
  Because `ModuleSlot` wraps `Rc<RefCell<T>>`, cloning the `Rc` out of `v` lets you call `sub.borrow_mut().method(v, ...)` while passing `v: &mut View` — avoid re-borrowing the same `sub` from inside `method`.

### Registering callbacks into `View`'s shell lifecycle
`view.rs` defines four hook traits (`WallHooks`, `FocusHooks`, `SettingsHooks`, `PanelHooks`) with default no-op implementations and installers (`v.install_wall_hooks(...)`, etc.). Implement your module's hook trait in your module so `View`'s shell methods (`mount_view`, `ViewBridge`, `resized`, `close_dialog`, `rail`, `ui_slots`, `tour`) dispatch into your code cleanly.

---

## 3. Shared helpers provided by `ui-shell`

- **`crate::measure`**:
  - `drawn_w(s, size, FontOpts)` / `icon_w(glyph, size)` — real `caution::text::Shaper` measurement using embedded Inter / JetBrains Mono / Lucide at DPR 2.
  - `text_w(s, size, mono)` — Go's fast rune-width estimate (`0.56`/`0.62` em).
  - `wrap_lines(s, size, width)`, `expand_tabs(ln)`, `trim_lines(s, lines, chars)`.
  - `icon(glyph, size, color)`, `kbd(keys)`, `kbd_w(keys)`, `chip(text, glyph)`, `ink_chip(text, glyph, ink)`, `code_chip(text, size)`, `icon_button(glyph, tip, fn)`.
- **`crate::icons`**:
  - Embedded bytes & data URIs: `INTER_FONT`, `MONO_FONT`, `ICON_FONT`, `APP_ICON`, `inter_uri()`, `mono_uri()`, `icon_uri()`.
  - All Lucide glyph constants (`IC_LOADER`, `IC_HAND`, `IC_CHECK`, …), `state_icon`, `state_token`, `agent_icon`, `OPERATOR_COLORS`, `OPERATOR_ICONS`, `operator_glyph`, `operator_ink`, `find_operator`, `session_glyph`.
  - Shaders & animated widgets: `ORBIT_FRAG`, `STILL_FRAG`, `SHIMMER_FRAG`, `PULSE_FRAG`, `StateMark`, `Glint`, `thinking`.
- **`crate::look`**:
  - `BACKGROUND_FRAG`, `OVERLAY_FRAG`, `theme_tokens_for`, `token_rgb_for`, `theme_look_of`, `glow_color`, `apply_need_look`, `View::apply_look`, `View::need_effect`.
- **`crate::view`**:
  - `fill()`, `park(node)`, `set_kids(&parent, &[nodes])`, `set_kid(&parent, &node, on)`, `value_of(&node)`, `caret_to_end(&node)`, `clip(s, n)`, `index_of(xs, x)`, `cols_for(w, h)`, `grid_cols(n)`, `MOD_LABEL`, `SHIFT_LABEL`, layout constants (`TILE_W`, `TILE_H`, `WALL_PAD`, `GAP`, `CLEAN_ICON_W`, …).

---

## 4. Testing without a window

Create a detached `ViewRef` with `View::new(None, hub, false)`. Detached `caution::Node` trees record all props and children with zero network or GPU dependency, matching Go's unit tests (`view_test.go`, `rail_test.go`, `ui_render_test.go`, `ui_slots_test.go`).
