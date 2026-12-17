# caution-ui contract (owner: ui-core)

Port of `caution/terminal/ui`. This file is the API the ui-text, ui-overlay,
ui-extra and proto workers code against. ui-core only extends it additively;
ask in `NEEDS-<you>.md` for changes.

## File ownership
| files | owner |
|---|---|
| lib.rs, Cargo.toml, CONTRACT.md, widget.rs, tree.rs, ui.rs, containers.rs, theme.rs, metrics.rs, semantics.rs, run.rs, contextmenu_hook.rs, testutil.rs, benches/ | ui-core |
| grid.rs, splitview.rs, veil.rs, icons.rs | ui-extra (wire+gfx worker; veil.rs/icons.rs already ported by core, now theirs) |
| textfield.rs, textarea.rs, richtext.rs, widgets.rs (Panel, Label, Button, Checkbox), controls.rs | ui-text |
| dialog.rs, glass.rs, contextmenu.rs, menubar.rs, tableview.rs, extras.rs (ImageView, Select, ShaderPane), termgrid.rs, termglyph.rs | ui-overlay |

Need a dependency? Ask ui-core (Cargo.toml). Every module is already declared in lib.rs.
Tests for your module go in your file (`#[cfg(test)] mod tests`) or `tests/<module>_*.rs` (use feature `testing`).

## 1. Node storage (tree.rs)
Go's pointer graph (`Core.Parent/Kids`, `self` back-pointer) → a generational arena inside `Ui`.
- `WidgetId` — Copy, Eq, Hash. Stable for the node's life; stale ids resolve to `None` everywhere.
- Create: `ui.create(MyWidget{..}) -> WidgetId`, `ui.create_with(w, core)`, `ui.create_boxed(Box<dyn Widget>, core)`. Nodes start detached.
- Structure: `ui.add(parent, kid)` (Go `Core.Add`), `ui.insert_kid(parent, kid, index)` (clamped; detaches from old parent first),
  `ui.detach(kid)`, `ui.move_kid(w, parent, index) -> bool` (refuses cycles), `ui.remove(id)` (detach + free the subtree),
  `ui.is_ancestor(a, n)`, `ui.for_each_in_subtree(id, &mut f)` (prune id maps before remove).
  All mark layout dirty. Wire insert/move/remove also call `ui.note_structural()` (proto's job, as in Go).
- Access: `ui.core(id) / core_mut(id) -> Option<&Core>`, `ui.bounds(id)`, `ui.parent(id)`, `ui.kids(id) -> &[WidgetId]`,
  `ui.kid(id, i)`, `ui.kid_count(id)`, `ui.exists(id)`.
- Concrete type (Go type assertion): `ui.downcast::<T>(id)`, `ui.downcast_mut::<T>(id)`, `ui.is::<T>(id)`,
  `ui.with::<T, R>(id, |t, ui| ..)` (mutable access to the widget AND the ui).
- Generic call: `ui.with_widget(id, |w: &mut dyn Widget, ui| ..)`.

**Re-entrancy rule**: while a `&mut self` widget method runs, its box is taken out of the slot. So inside your own
methods call `self.foo(cx, id, ..)`, never `cx.<dispatch>(id)` on yourself (it sees an empty slot → default/None).

## 2. Core (widget.rs)
`Core` = Go `Core`: `parent, kids, frame: Option<Rect>, anchors: Option<Anchors>, dock: DockSide, stack_size: StackSize,
grid_span, width/height: Option<f32>, clips, no_fade, fade_in/slide_in: Duration, effect: Option<Effect>, window_drag,
tip, mouse_cursor, sound_token, context_items/on_context_pick, pop_menu_items/on_pop_menu_pick,
selection_items/on_selection_pick, on_click: Option<Callback>, disabled, bounds: Rect`, plus private cache/anim state.
Callbacks: `Callback = Rc<dyn Fn(&mut Ui)>`, `IdCallback = Rc<dyn Fn(&mut Ui, i32)>`,
`SelectionCallback = Rc<dyn Fn(&mut Ui, id, start, end)>`. Clone the Rc out, then call with the ui.
Widget-specific callbacks should follow the same shape (`Rc<dyn Fn(&mut Ui, ..)>`).

Value types: `Size{w,h}`, `Anchors{left,right,top,bottom,center_x,center_y: Option<f32>}` (`Anchors::fill(inset)`),
`DockSide::{Fill,Top,Bottom,Left,Right}` (`parse`), `SizeKind::{Content,Fixed,Fill}`, `StackSize{kind,px,weight}`,
`Effect{frag,uniforms,animate}`, `Key{name,meta,ctrl,shift,alt,text}`, `ContextItem{id,title,sep,checked,disabled}`
(defined here, used by contextmenu.rs), `contains(rect,x,y)`, `paint_focus_ring(dl, rect, radius)` (Go PaintFocusRing
lives in core; widgets.rs must not redefine it), `corners(r)`, `uniforms1(name, v)`.

## 3. The Widget trait (widget.rs)
Every method has the Go `Core` default; override what your Go type overrides. `cx: &mut Ui` (or `&Ui` for pure
queries) + own `id` on every call. Signatures (abridged):
- layout: `intrinsic_size(&mut self, cx, id) -> Size` (must be side-effect free apart from caches: core
  layout calls it lazily, only when anchors/HFW don't decide), `min_content_width(&mut self, cx, id) -> Option<f32>`
  (Go MinContentWidth capability; Label/RichText; dispatch `ui.min_content_width(id)`), `height_for_width(&mut self, cx, id, w) -> Option<f32>`,
  `layout_children(&mut self, cx, id)` (default = anchors/frame `cx.layout_into(id, bounds)`).
- paint: `paint_self(&mut self, cx, id, dl)`, `paint_overlay(..)`, `paint_tree(.., dl, old_base)` (default
  `widget::paint_tree_default` — reuse, cull, layers; rarely override), `clip_radius(&self, cx, id) -> f32`.
- queries: `interactive`, `focusable` (default: has on_click), `cursor -> &'static str`, `semantics -> Option<Semantic>`,
  `hit_test(&mut self, cx, id, x, y) -> Option<WidgetId>` (default `widget::hit_test_default`), `tip_at` (Go PointTipper).
- events: `on_key(&mut self, cx, id, &Key) -> bool`, `on_char(.., char) -> bool`, `on_focus_change(.., bool)`, `activate`,
  `on_pointer_down(.., x, y, detail)`, `on_pointer_drag`, `on_pointer_up`, `on_hover_change(.., bool)`, `on_pointer_hover`,
  `on_button(.., button, down, x, y, &Key) -> Option<bool>` (Go buttonTaker; None = not a taker), `raw_keys(&self,..)`.
- scrolling (Go ScrollTarget/HScrollTarget): `is_scroll_target() -> bool` (return true to opt in), `scrollable`, `scrollable_x`,
  `scroll_by(.., dy)`, `scroll_by_x(.., dx)`, `scroll_y()`.
- timers: `blink_tick(&self, cx, id) -> Option<Duration>` (focused widget's TickIn share), `note_tick` (focused NoteTick),
  `on_window_active(.., active)` (focused widget; Go touch()+InvalidateWidget).
- selection owner: `glyph_text(&self, cx, id, start, end) -> Option<String>`.
- capabilities replacing Go concrete-type switches in ui.go:
  - `text_input(&mut self) -> Option<&mut dyn TextInput>` + `text_input_ref(&self)` — TextField and TextArea implement
    `TextInput { value, placeholder, selection, multiline, sync_from_host, select_all, force_clear, on_tab, nav_text, on_nav, nav_dismiss }`.
  - `glass(&mut self) -> Option<&mut dyn GlassInput>` — Glass implements `GlassInput { wants_right, wants_wheel, rpick_at, rdrag_at, rdrop_at, wheel_at }`.
  - `is_dialog()`, `dialog_dismiss(&mut self, cx, id) -> bool` (Escape: sound "close" + OnDismiss).
  - `is_button()`, `is_default_button()` (Button.Default; ui checks core.disabled).
  - `is_scroll_view()` (ScrollView, containers.rs), `is_veil()`.
  - `menubar_reset(&mut self, cx, id)`, `menu_combo(&self, &str) -> Option<i32>`, `menu_perform(&mut self, cx, id, item) -> bool` (MenuBar).
  - `activate_row(&mut self, cx, id, row) -> bool` (TableView, accessibility Activate).
- `Plain` = a behaviour-less widget (Go bare `Core`).

## 4. Ui (ui.rs)
Fields set by the host: `measure: Option<MeasureFn>` (`Arc<dyn Fn(&Font,&str)->Arc<Run>+Send+Sync>`), `on_invalidate`,
`set_cursor`, `write_clipboard`, `save_file`, `read_clipboard`, `paste_image`, `image_ready`, `host_text`, `key_combos`,
`on_key_combo`, `on_aux`, `on_input`, `sounds`, `play_sound`, `root/overlay/banner/menubar: Option<WidgetId>`,
`menubar_shown`, `menu_auto_hide`.
- Text: `ui.measure(&font, s) -> Arc<Run>` (`Run{glyphs: Vec<Placed{gid,x,cluster(rune index)}>, width, ascent, descent}`,
  run.rs; will become a re-export of caution-text's types), `glyph_available`, `measure_epoch()` (bump → re-shape caches).
- Layout helpers for container widgets: `size_of(id)` (Go sizeOf), `height_at(id, w, fallback)`, `intrinsic_size(id)`,
  `height_for_width(id, w)`, `set_bounds(id, rect)`, `layout_subtree(id)` (call after setting a kid's bounds; skips clean
  kids whose bounds didn't change), `layout_into(id, rect)` (Go Core.LayoutInto).
- Damage / invalidation: `invalidate_widget(id)` (Go InvalidateWidget: dirty + layout-dirty up the chain + wake),
  `mark_dirty(id)` (no wake), `invalidate_layout(id)`, `damage(Some(id))` (wire `set`), `invalidate_all()`,
  `note_structural()`, `remeasure()`.
- Node ops needing the ui: `request_focus(id)`, `request_reveal(id)`, `set_disabled(id, on)`, `widget_sound(id, token)`
  (Go Core.sound), `sound(token)`, `start_fade_out(id, d)`, `start_slide_out(id, d)`, core `faded_out()/slid_out()`.
- Dispatch from outside a widget: `hit_test(id,x,y)`, `hit_test_kids(id,x,y)`, `paint_tree(id, dl, old_base)`,
  `paint_kids(..)`, `try_reuse(..)`, `focusable(id)`, `interactive(id)`, `scroll_by(id, dy)`, `cursor_of(id)`.
- Focus/selection: `set_focus(Option<id>, via_keyboard)`, `focus_widget`, `focused()`, `hovered()`, `active()`, `is_focused`,
  `click_focused`, `show_focus_ring`, `move_focus(dir)`, `tab_out(id, dir)`, `reveal_widget(id)`, `selection_for(id)`,
  `set_selection(id, start, end)`, `move_selection_end(id, end)`, `clear_selection()`, `selected_text()`.
- Overlays: `open_overlay(id)`, `close_overlay()` (sound "close"), `dismiss_overlay()`, `view_w()/view_h()` (Go lastW/lastH),
  `bar()`, `toggle_menubar()`, `hide_menubar()`, `menubar_h()`, `last_dialog(Some(root))`.
- Frames: `build_frame(w, h) -> &DisplayList` (Ui owns a double buffer; `prev_frame()` is the previous one for damage
  diffing; `reused()` counts retained commands copied). `tick_in() -> Option<Duration>`, `note_tick()`.
- Input: `pointer_down/move/up(x,y)`, `wheel(x,y,dx,dy)`, `key_down(&Key) -> bool`, `char_input(char)`,
  `context_click(x,y)`, `right_down/right_up`, `aux_down(button)`, `button(button, down, x, y, &Key)`,
  `window_drag_at(x,y)`, `set_window_active(bool)`, `focused_text() -> Option<TextState>`, `sync_text(..)`,
  `semantics() -> Vec<SemanticNode>`, `activate(id, row)`.
- Motion: `set_motion(Motion)`, `set_system_reduced_motion`, `reduced_motion()`, `animate_theme(tokens)`, `apply_metrics(tokens)`.
- Clock: `set_clock(Some(instant))` pins time (tests).
- Inherent `impl Ui` blocks may be added in your own module for your feature (as Go defines UI methods in menubar.go,
  contextmenu.go); fields are `pub(crate)`.

## 5. Overlay hooks
ui.rs calls `contextmenu_hook::{context_click(ui,x,y), open_pop_menu(ui, owner)}`. ui-overlay: implement
`pub(crate) fn context_click(ui: &mut Ui, x: f32, y: f32)` and `pub(crate) fn open_pop_menu(ui: &mut Ui, owner: WidgetId)`
in contextmenu.rs; ui-core then forwards the hook to them. `SetMenubar` lives in menubar.rs and sets `ui.menubar`
(keep `ui.menubar_shown` as Go's `MenuBar.shown`).

## 6. Theme / metrics
Thread-local (Go globals). `theme::color(T::Ink)` (fast; `T` = the 13 built-ins: Bg, Accent, Ink, InkDim, InkFaint,
Panel, PanelAlt, PanelInset, Edge, EdgeSoft, Titlebar, Control, ControlEdge), `theme::tok("name") -> Option<Color>`,
`theme::TokenRef` (store a node's colour token), `theme::apply_theme`, `theme::reset_theme()`.
`metrics() -> MetricSet` (Copy; `radius_control, radius_popover, radius_panel, border_width, focus_ring, control_height,
control_pad_x, row_height, table_header_h, table_cell_pad_x, checkbox_size, slider_thumb, slider_track, dialog_title_h,
space_pad, space_gap`, `checkbox_radius()`), `metrics::reset_metrics()`.

## 7. testutil (feature `testing` or cfg(test))
`fake_ui()` (7px/rune, ascent 10, descent 3), `rich_ui()` (mono 10px), `real_ui()`, `layout(u, root, w, h)`,
`want_bounds(u, id, x, y, w, h)`, `mount(u, root)` (set root + 800x600 frame), `frame(u) -> Vec<Cmd>`,
`frames(u, n)` (16ms steps on a pinned clock), `advance(u, d)`, `count(cmds, kind)`, `painted_text`, `text_at`,
`fills_of`, `key(u, "Enter")`, `key_with(u, Key)`, `combo(u, "cmd+shift+a")`, `type_text(u, "abc")`, `click(u,x,y)`,
`click_on(u, id)`, `drag`, `tick_in(u)`, `selected_text(u)`, `bench_tree(u, rows) -> WidgetId`.

## 8. Benches (bench.rs, public)
`bench::bench_tree(ui, rows) -> (root, first_label)`, `bench::layout_only(ui, root, w, h)`,
`bench::paint_only(ui, root, &mut dl)`, `bench::set_label(ui, label, text)` — the Go frame_bench scene and bodies
(BuildFrameFull/OneLabel/Clean = `ui.build_frame`). criterion: `cargo bench -p caution-ui --features testing`.
Allocation budget test: `tests/allocs.rs` (clean frame, layout-only and full frame allocate 0 times today).

## Performance rules
No per-frame allocation in layout/paint: reuse Vec fields (`clear()`), prefer `theme::color(T::..)` over name lookups,
cache shaped runs keyed by `measure_epoch()`. Paint cost is skipped automatically for clean subtrees (retained reuse)
as long as you call `cx.invalidate_widget(id)` whenever visible state changes.
