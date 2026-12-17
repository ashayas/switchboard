//! Port of terminal/ui/tableview.go: virtualised rows, sort, column resize, tree mode.
//!
//! Performance: only visible rows are painted; cells are `Arc<str>` so painting
//! clones refcounts; column widths go into a reused buffer; header titles with
//! sort arrows are built once per `set_columns`, not per frame.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use caution_gfx::{corner_radius, Corners, DisplayList, Font, FontOpts, Rect, RectOpts};

use crate::semantics::{Role, Semantic, SemanticRow};
use crate::theme::{color, T};
use crate::{contains, metrics, paint_focus_ring, Key, Ui, Widget, WidgetId};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CellKind {
    #[default]
    Text,
    Button,
    Checkbox,
    Progress,
}

impl CellKind {
    pub fn parse(s: &str) -> Self {
        match s {
            "button" => CellKind::Button,
            "checkbox" => CellKind::Checkbox,
            "progress" => CellKind::Progress,
            _ => CellKind::Text,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct TableColumn {
    pub key: Arc<str>,
    pub title: Arc<str>,
    pub weight: f32,
    pub width: f32,
    pub kind: CellKind,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowMeta {
    pub key: Arc<str>,
    pub depth: i32,
    pub expandable: bool,
    pub expanded: bool,
}

static HEADER_FONT: LazyLock<Font> = LazyLock::new(|| Font::new(12.0, FontOpts { weight: 600, ..Default::default() }));
static CELL_FONT: LazyLock<Font> = LazyLock::new(|| Font::new(13.0, FontOpts::default()));

const TBL_OVERSCAN: i32 = 12;
const TBL_REPORT: Duration = Duration::from_millis(100);
const TREE_INDENT: f32 = 14.0;
const TREE_GLYPH_W: f32 = 18.0;
const SORT_ASC: &str = "  ↑";
const SORT_DESC: &str = "  ↓";
const MIN_COL_W: f32 = 80.0;
const MAX_CACHED_ROWS: usize = 2000;
const KEEP_ROWS: i32 = 600;
/// Go containers.go scrollGutter.
const SCROLL_GUTTER: f32 = 10.0;

fn tbl_header_h() -> f32 {
    metrics().table_header_h
}
fn tbl_cell_pad() -> f32 {
    metrics().table_cell_pad_x
}

/// Header strings derived from a column, built once.
#[derive(Clone, Debug, Default)]
struct ColTitles {
    asc: Arc<str>,
    desc: Arc<str>,
}

pub type RowFn = Rc<dyn Fn(&mut Ui, i32, &str)>;

pub struct TableView {
    // Go embeds Scroller; the table keeps the same state with its own viewport (rows area).
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub content_w: f32,
    pub content_h: f32,
    drag_grab: Option<f32>,
    drag_grab_x: Option<f32>,

    columns: Vec<TableColumn>,
    titles: Vec<ColTitles>,
    pub row_count: i32,
    pub row_height: f32,
    pub sort_key: Arc<str>,
    /// "asc" or "desc" (anything but "asc" paints the descending arrow, as in Go).
    pub sort_dir: Arc<str>,
    pub selected: i32,
    pub key_col: i32,
    pub selected_key: Arc<str>,
    pub tree: bool,

    pub on_visible_range: Option<Rc<dyn Fn(&mut Ui, i32, i32)>>,
    pub on_sort: Option<Rc<dyn Fn(&mut Ui, &str, bool)>>,
    pub on_row_select: Option<RowFn>,
    pub on_row_activate: Option<RowFn>,
    pub on_toggle: Option<RowFn>,
    /// (row, row key, column key, new value)
    pub on_cell_activate: Option<Rc<dyn Fn(&mut Ui, i32, &str, &str, &str)>>,
    pub on_col_resize: Option<Rc<dyn Fn(&mut Ui, &str, f32)>>,

    col_overrides: HashMap<Arc<str>, f32>,
    col_drag_idx: i32,
    col_drag_x: f32,
    col_drag_w: f32,
    hover_divider: i32,

    cache: HashMap<i32, Vec<Arc<str>>>,
    meta: HashMap<i32, RowMeta>,
    hover_row: i32,
    cursor_row: i32,
    last_down_row: i32,
    last_sent: (i32, i32),
    has_sent: bool,
    last_sent_at: Option<Instant>,

    /// Reused column-width buffer (Go allocates in colWidths each call).
    widths: Vec<f32>,
    /// Reused scratch for eviction.
    evict: Vec<i32>,
}

static EMPTY: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from(""));
static ASC: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("asc"));
static DESC: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("desc"));

impl Default for TableView {
    fn default() -> Self {
        Self::new()
    }
}

impl TableView {
    /// Go `NewTableView`. Create the node with `core.clips = true` (Go sets `t.Clips`):
    /// `ui.create_with(TableView::new(), TableView::core())`.
    pub fn new() -> Self {
        TableView {
            scroll_x: 0.0,
            scroll_y: 0.0,
            content_w: 0.0,
            content_h: 0.0,
            drag_grab: None,
            drag_grab_x: None,
            columns: Vec::new(),
            titles: Vec::new(),
            row_count: 0,
            row_height: 0.0,
            sort_key: EMPTY.clone(),
            sort_dir: EMPTY.clone(),
            selected: -1,
            key_col: -1,
            selected_key: EMPTY.clone(),
            tree: false,
            on_visible_range: None,
            on_sort: None,
            on_row_select: None,
            on_row_activate: None,
            on_toggle: None,
            on_cell_activate: None,
            on_col_resize: None,
            col_overrides: HashMap::new(),
            col_drag_idx: -1,
            col_drag_x: 0.0,
            col_drag_w: 0.0,
            hover_divider: -1,
            cache: HashMap::new(),
            meta: HashMap::new(),
            hover_row: -1,
            cursor_row: -1,
            last_down_row: -1,
            last_sent: (0, 0),
            has_sent: false,
            last_sent_at: None,
            widths: Vec::new(),
            evict: Vec::new(),
        }
    }

    /// The core a table node starts with (Go `t.Clips = true`).
    pub fn core() -> crate::Core {
        crate::Core { clips: true, ..Default::default() }
    }

    pub fn columns(&self) -> &[TableColumn] {
        &self.columns
    }

    pub fn set_columns(&mut self, cols: Vec<TableColumn>) {
        self.titles.clear();
        self.titles.extend(cols.iter().map(|c| ColTitles {
            asc: Arc::from(format!("{}{}", c.title, SORT_ASC)),
            desc: Arc::from(format!("{}{}", c.title, SORT_DESC)),
        }));
        self.columns = cols;
    }

    fn row_h(&self) -> f32 {
        if self.row_height > 0.0 {
            self.row_height
        } else {
            metrics().row_height
        }
    }

    /// The rows area: bounds minus the header (Go viewportFn).
    fn viewport(&self, cx: &Ui, id: WidgetId) -> Rect {
        let b = cx.bounds(id);
        Rect::new(b.x, b.y + tbl_header_h(), b.w, (b.h - tbl_header_h()).max(0.0))
    }

    fn max_scroll(&self, v: Rect) -> f32 {
        (self.content_h - v.h).max(0.0)
    }
    fn max_scroll_x(&self, v: Rect) -> f32 {
        (self.content_w - v.w).max(0.0)
    }

    fn clamp_scroll(&mut self, v: Rect) {
        self.scroll_y = self.scroll_y.max(0.0).min(self.max_scroll(v));
        self.scroll_x = self.scroll_x.max(0.0).min(self.max_scroll_x(v));
    }

    fn thumb_rect(&self, v: Rect) -> Option<Rect> {
        if self.max_scroll(v) <= 0.5 {
            return None;
        }
        let track = v.h - 8.0;
        let h = (track * (v.h / self.content_h)).max(28.0);
        let y = v.y + 4.0 + (self.scroll_y / self.max_scroll(v)) * (track - h);
        Some(Rect::new(v.x + v.w - SCROLL_GUTTER, y, 6.0, h))
    }

    fn h_thumb_rect(&self, v: Rect) -> Option<Rect> {
        if self.max_scroll_x(v) <= 0.5 {
            return None;
        }
        let track = v.w - 8.0;
        let w = (track * (v.w / self.content_w)).max(28.0);
        let x = v.x + 4.0 + (self.scroll_x / self.max_scroll_x(v)) * (track - w);
        Some(Rect::new(x, v.y + v.h - 10.0, w, 6.0))
    }

    fn thumb_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) -> bool {
        let v = self.viewport(cx, id);
        if let Some(t) = self.thumb_rect(v).filter(|t| contains(*t, x, y)) {
            self.drag_grab = Some(y - t.y);
            cx.invalidate_widget(id);
            return true;
        }
        if let Some(t) = self.h_thumb_rect(v).filter(|t| contains(*t, x, y)) {
            self.drag_grab_x = Some(x - t.x);
            cx.invalidate_widget(id);
            return true;
        }
        false
    }

    fn thumb_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) -> bool {
        let v = self.viewport(cx, id);
        if let Some(grab) = self.drag_grab {
            let track = v.h - 8.0;
            let h = (track * (v.h / self.content_h)).max(28.0);
            let rng = track - h;
            if rng > 0.0 {
                let ratio = (y - grab - (v.y + 4.0)) / rng;
                let next = (ratio * self.max_scroll(v)).max(0.0).min(self.max_scroll(v));
                if next != self.scroll_y {
                    self.scroll_y = next;
                    cx.invalidate_widget(id);
                }
            }
            return true;
        }
        if let Some(grab) = self.drag_grab_x {
            let track = v.w - 8.0;
            let w = (track * (v.w / self.content_w)).max(28.0);
            let rng = track - w;
            if rng > 0.0 {
                let ratio = (x - grab - (v.x + 4.0)) / rng;
                let next = (ratio * self.max_scroll_x(v)).max(0.0).min(self.max_scroll_x(v));
                if next != self.scroll_x {
                    self.scroll_x = next;
                    cx.invalidate_widget(id);
                }
            }
            return true;
        }
        false
    }

    fn thumb_up(&mut self, cx: &mut Ui, id: WidgetId) {
        if self.drag_grab.is_some() || self.drag_grab_x.is_some() {
            self.drag_grab = None;
            self.drag_grab_x = None;
            cx.invalidate_widget(id);
        }
    }

    fn toggle_row(&mut self, cx: &mut Ui, id: WidgetId, row: i32) {
        let Some(m) = self.meta.get(&row) else { return };
        let Some(f) = self.on_toggle.clone().filter(|_| m.expandable) else { return };
        let key = m.key.clone();
        cx.widget_sound(id, "toggle");
        f(cx, row, &key);
    }

    pub fn reveal_row(&mut self, cx: &mut Ui, id: WidgetId, i: i32) {
        let v = self.viewport(cx, id);
        let top = i as f32 * self.row_h();
        let bot = top + self.row_h();
        if top < self.scroll_y {
            self.scroll_y = top;
        } else if bot > self.scroll_y + v.h {
            self.scroll_y = bot - v.h;
        }
        self.clamp_scroll(v);
        cx.invalidate_widget(id);
    }

    /// Caches a block of rows (Go `ApplyRows`). The caller invalidates (`cx.invalidate_widget(id)`).
    pub fn apply_rows(&mut self, cx: &Ui, id: WidgetId, start: i32, rows: Vec<Vec<Arc<str>>>, meta: Vec<RowMeta>, reset: bool) {
        if reset {
            self.cache.clear();
            self.meta.clear();
        }
        for (i, r) in rows.into_iter().enumerate() {
            self.cache.insert(start + i as i32, r);
        }
        for (i, m) in meta.into_iter().enumerate() {
            self.meta.insert(start + i as i32, m);
        }
        let v = self.viewport(cx, id);
        self.evict_far_rows(v);
    }

    fn evict_far_rows(&mut self, v: Rect) {
        if self.cache.len() <= MAX_CACHED_ROWS {
            return;
        }
        let first = (self.scroll_y / self.row_h()) as i32;
        let last = ((self.scroll_y + v.h) / self.row_h()) as i32;
        self.evict.clear();
        self.evict.extend(self.cache.keys().copied().filter(|&k| k < first - KEEP_ROWS || k > last + KEEP_ROWS));
        for k in &self.evict {
            self.cache.remove(k);
            self.meta.remove(k);
        }
    }

    fn divider_at(&mut self, cx: &Ui, id: WidgetId, x: f32, y: f32) -> i32 {
        let b = cx.bounds(id);
        if y >= b.y + tbl_header_h() {
            return -1;
        }
        self.col_widths(cx, id);
        let mut cx_ = b.x - self.scroll_x;
        for i in 0..self.columns.len().saturating_sub(1) {
            cx_ += self.widths[i];
            if (x - cx_).abs() <= 4.0 {
                return i as i32;
            }
        }
        -1
    }

    fn do_activate_row(&mut self, cx: &mut Ui, id: WidgetId, row: i32) {
        let Some(f) = self.on_row_activate.clone() else { return };
        let key = if self.tree || self.key_col >= 0 {
            let key = self.row_key_of(row);
            if key.is_empty() {
                return;
            }
            key
        } else {
            EMPTY.clone()
        };
        cx.widget_sound(id, "press");
        f(cx, row, &key);
    }

    fn col_index_at(&mut self, cx: &Ui, id: WidgetId, x: f32) -> i32 {
        self.col_widths(cx, id);
        let mut cx_ = cx.bounds(id).x - self.scroll_x;
        for i in 0..self.columns.len() {
            cx_ += self.widths[i];
            if x < cx_ {
                return i as i32;
            }
        }
        -1
    }

    fn is_selected(&self, i: i32, data: Option<&Vec<Arc<str>>>) -> bool {
        if self.tree {
            return !self.selected_key.is_empty()
                && self.meta.get(&i).map(|m| &*m.key).unwrap_or("") == &*self.selected_key;
        }
        if self.key_col >= 0 {
            return !self.selected_key.is_empty()
                && data.and_then(|d| d.get(self.key_col as usize)).is_some_and(|k| *k == self.selected_key);
        }
        i == self.selected
    }

    fn row_key_of(&self, row: i32) -> Arc<str> {
        if self.tree {
            return self.meta.get(&row).map(|m| m.key.clone()).unwrap_or_else(|| EMPTY.clone());
        }
        if self.key_col >= 0 {
            if let Some(k) = self.cache.get(&row).and_then(|d| d.get(self.key_col as usize)) {
                return k.clone();
            }
        }
        EMPTY.clone()
    }

    /// Go `selectRow` (also the accessibility Activate path).
    pub fn select_row(&mut self, cx: &mut Ui, id: WidgetId, row: i32) {
        self.cursor_row = row;
        let key = if self.tree || self.key_col >= 0 {
            let key = self.row_key_of(row);
            if key.is_empty() {
                return;
            }
            self.selected_key = key.clone();
            key
        } else {
            self.selected = row;
            EMPTY.clone()
        };
        cx.widget_sound(id, "select");
        cx.invalidate_widget(id);
        if let Some(f) = self.on_row_select.clone() {
            f(cx, row, &key);
        }
    }

    fn row_at(&self, cx: &Ui, id: WidgetId, y: f32) -> i32 {
        let v = self.viewport(cx, id);
        // Go's int() truncates toward zero, so a point just above the viewport maps to row 0 too.
        let i = ((y - v.y + self.scroll_y) / self.row_h()) as i32;
        if i >= 0 && i < self.row_count {
            i
        } else {
            -1
        }
    }

    /// Recomputes `self.widths` (Go `colWidths`) without allocating once the buffer has grown.
    fn col_widths(&mut self, cx: &Ui, id: WidgetId) {
        let n = self.columns.len();
        self.widths.clear();
        self.widths.resize(n, 0.0);
        let (mut fixed, mut weight_sum) = (0.0f32, 0.0f32);
        for i in 0..n {
            let c = &self.columns[i];
            let w = self.col_overrides.get(&c.key).copied().unwrap_or(c.width);
            let px = if w <= 0.0 { 0.0 } else { w.max(self.header_min_w(cx, i)) };
            self.widths[i] = px;
            if px > 0.0 {
                fixed += px;
            } else {
                weight_sum += weight_or_1(self.columns[i].weight);
            }
        }
        let free = (cx.bounds(id).w - fixed).max(0.0);
        let ws = if weight_sum == 0.0 { 1.0 } else { weight_sum };
        for i in 0..n {
            if self.widths[i] == 0.0 {
                let share = free * weight_or_1(self.columns[i].weight) / ws;
                self.widths[i] = MIN_COL_W.max(share).max(self.header_min_w(cx, i));
            }
        }
    }

    /// Leaves room for the sort arrow so sorting does not clip it.
    fn header_min_w(&self, cx: &Ui, i: usize) -> f32 {
        if cx.measure.is_none() {
            return 0.0;
        }
        let t = &self.titles[i];
        let arrow = cx.measure(&HEADER_FONT, &t.asc).width.max(cx.measure(&HEADER_FONT, &t.desc).width);
        arrow.ceil() + 2.0 * tbl_cell_pad()
    }

    fn report_range(&mut self, cx: &mut Ui, id: WidgetId, start: i32, end: i32) {
        let Some(f) = self.on_visible_range.clone() else { return };
        if end < start || (self.has_sent && (start, end) == self.last_sent) {
            return;
        }
        let now = cx.now();
        if self.has_sent && self.last_sent_at.is_some_and(|t| now.saturating_duration_since(t) < TBL_REPORT) {
            cx.invalidate_widget(id);
            return;
        }
        self.last_sent = (start, end);
        self.has_sent = true;
        self.last_sent_at = Some(now);
        f(cx, start, end);
    }
}

impl Widget for TableView {
    fn layout_children(&mut self, cx: &mut Ui, id: WidgetId) {
        self.content_h = self.row_count as f32 * self.row_h();
        self.col_widths(cx, id);
        self.content_w = self.widths.iter().sum();
        let v = self.viewport(cx, id);
        self.clamp_scroll(v);
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let mx = metrics();
        let b = cx.bounds(id);
        let v = self.viewport(cx, id);
        self.col_widths(cx, id);
        if cx.show_focus_ring(id) {
            paint_focus_ring(dl, b, mx.radius_control);
        }
        let hh = tbl_header_h();
        let pad = tbl_cell_pad();
        let (ink, ink_dim, accent) = (color(T::Ink), color(T::InkDim), color(T::Accent));

        dl.fill(
            Rect::new(b.x, b.y, b.w, hh),
            color(T::Titlebar),
            Corners { tl: mx.radius_control, tr: mx.radius_control, ..Default::default() },
        );
        dl.push_clip(Rect::new(b.x, b.y, b.w, hh));
        let mut hx = b.x - self.scroll_x;
        for (i, c) in self.columns.iter().enumerate() {
            let w = self.widths[i];
            let title = if !self.sort_key.is_empty() && c.key == self.sort_key {
                if &*self.sort_dir == "asc" {
                    &self.titles[i].asc
                } else {
                    &self.titles[i].desc
                }
            } else {
                &c.title
            };
            let m = cx.measure(&HEADER_FONT, title);
            dl.push_clip(Rect::new(hx, b.y, w, hh));
            dl.text(title.clone(), hx + pad, b.y + (hh - (m.ascent + m.descent)) / 2.0, HEADER_FONT.clone(), ink_dim);
            dl.pop_clip();
            hx += w;
        }
        dl.pop_clip();
        let hair = mx.border_width;
        dl.fill(Rect::new(b.x, b.y + hh - hair, b.w, hair), color(T::Edge), Default::default());

        if self.row_count <= 0 || v.h <= 0.0 {
            return;
        }
        let rh = self.row_h();
        let first = ((self.scroll_y / rh) as i32).max(0);
        let last = (self.row_count - 1).min(((self.scroll_y + v.h) / rh) as i32);
        let fm = cx.measure(&CELL_FONT, "M");
        let cell_text_h = fm.ascent + fm.descent;

        dl.push_clip(v);
        for i in first..=last {
            let y = v.y + i as f32 * rh - self.scroll_y;
            let row_rect = Rect::new(b.x, y, b.w, rh);
            let data = self.cache.get(&i);
            if self.is_selected(i, data) {
                dl.fill(row_rect, accent.with_alpha(0.22), Default::default());
            } else if i == self.hover_row {
                dl.fill(row_rect, ink.with_alpha(0.05), Default::default());
            } else if i % 2 == 1 {
                dl.fill(row_rect, ink.with_alpha(0.02), Default::default());
            }

            let text_y = y + (rh - cell_text_h) / 2.0;
            let mut x = b.x - self.scroll_x;
            for (ci, col) in self.columns.iter().enumerate() {
                let w = self.widths[ci];
                if let Some(data) = data {
                    let cell: &Arc<str> = data.get(ci).unwrap_or(&EMPTY);
                    let mut tx = x + pad;
                    if self.tree && ci == 0 {
                        let (depth, expandable, expanded) =
                            self.meta.get(&i).map(|m| (m.depth, m.expandable, m.expanded)).unwrap_or((0, false, false));
                        tx += depth as f32 * TREE_INDENT;
                        if expandable {
                            paint_disclosure(dl, tx.floor(), (y + rh / 2.0).floor(), expanded);
                        }
                        tx += TREE_GLYPH_W;
                    }
                    dl.push_clip(Rect::new(x, y, w - 4.0, rh));
                    match col.kind {
                        CellKind::Progress => {
                            let bw = (w - 2.0 * pad - (tx - x - pad)).max(24.0);
                            let bar = Rect::new(tx, (y + rh / 2.0 - 3.0).floor(), bw, 6.0);
                            dl.rect(
                                bar,
                                color(T::PanelInset),
                                RectOpts {
                                    radius: corner_radius(3.0),
                                    border_width: mx.border_width,
                                    border_color: Some(color(T::EdgeSoft)),
                                },
                            );
                            let f = parse_cell_float(cell);
                            if f > 0.0 {
                                dl.fill(Rect::new(bar.x, bar.y, (bar.w * f).max(6.0), 6.0), accent, corner_radius(3.0));
                            }
                        }
                        CellKind::Checkbox => {
                            let cb = Rect::new(tx, (y + rh / 2.0 - 8.0).floor(), 16.0, 16.0);
                            dl.rect(
                                cb,
                                color(T::Control),
                                RectOpts {
                                    radius: corner_radius(mx.radius_control.min(4.0)),
                                    border_width: mx.border_width,
                                    border_color: Some(color(T::ControlEdge)),
                                },
                            );
                            if cell_truthy(cell) {
                                dl.fill(
                                    Rect::new(cb.x + 4.0, cb.y + 4.0, 8.0, 8.0),
                                    accent,
                                    corner_radius(mx.radius_control.min(2.0)),
                                );
                            }
                        }
                        CellKind::Button => {
                            let m = cx.measure(&CELL_FONT, cell);
                            let bw = (w - 2.0 * pad).min(m.width + 24.0);
                            let bt = Rect::new(tx, y + 5.0, bw.max(28.0), rh - 10.0);
                            dl.rect(
                                bt,
                                color(T::Control),
                                RectOpts {
                                    radius: corner_radius(mx.radius_control),
                                    border_width: mx.border_width,
                                    border_color: Some(color(T::ControlEdge)),
                                },
                            );
                            dl.text(cell.clone(), bt.x + (bt.w - m.width) / 2.0, text_y, CELL_FONT.clone(), ink);
                        }
                        CellKind::Text => dl.text(cell.clone(), tx, text_y, CELL_FONT.clone(), ink),
                    }
                    dl.pop_clip();
                } else {
                    dl.fill(
                        Rect::new(x + pad, y + rh / 2.0 - 4.0, (w * 0.55).max(24.0), 8.0),
                        ink.with_alpha(0.06),
                        corner_radius(4.0),
                    );
                }
                x += w;
            }
        }
        dl.pop_clip();

        self.report_range(cx, id, (first - TBL_OVERSCAN).max(0), (self.row_count - 1).min(last + TBL_OVERSCAN));
    }

    /// Go Scroller.PaintOverlay: the scroll thumbs.
    fn paint_overlay(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let v = self.viewport(cx, id);
        let ink = color(T::Ink);
        if let Some(t) = self.thumb_rect(v) {
            let a = if self.drag_grab.is_some() { 0.5 } else { 0.25 };
            dl.fill(t, ink.with_alpha(a), corner_radius(3.0));
        }
        if let Some(t) = self.h_thumb_rect(v) {
            let a = if self.drag_grab_x.is_some() { 0.5 } else { 0.25 };
            dl.fill(t, ink.with_alpha(a), corner_radius(3.0));
        }
    }

    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }
    fn focusable(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }

    fn semantics(&self, cx: &Ui, id: WidgetId) -> Option<Semantic> {
        let v = self.viewport(cx, id);
        let b = cx.bounds(id);
        let mut rows = Vec::new();
        if self.row_count > 0 && v.h > 0.0 {
            let rh = self.row_h();
            let first = ((self.scroll_y / rh) as i32).max(0);
            let last = (self.row_count - 1).min(((self.scroll_y + v.h) / rh) as i32);
            for i in first..=last {
                let Some(data) = self.cache.get(&i) else { continue };
                rows.push(SemanticRow {
                    label: data.iter().map(|s| &**s).collect::<Vec<_>>().join(" · "),
                    index: i,
                    selected: self.is_selected(i, Some(data)),
                    bounds: Rect::new(b.x, v.y + i as f32 * rh - self.scroll_y, b.w, rh),
                });
            }
        }
        let titles: Vec<&str> = self.columns.iter().map(|c| &*c.title).collect();
        Some(Semantic {
            role: Role::Grid,
            label: format!("table ({}), {} rows", titles.join(", "), self.row_count),
            row_count: self.row_count,
            rows,
            ..Default::default()
        })
    }

    fn hit_test(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) -> Option<WidgetId> {
        contains(cx.bounds(id), x, y).then_some(id)
    }

    fn cursor(&self, _cx: &Ui, _id: WidgetId) -> &'static str {
        if self.hover_divider >= 0 || self.col_drag_idx >= 0 {
            "col-resize"
        } else {
            ""
        }
    }

    fn on_key(&mut self, cx: &mut Ui, id: WidgetId, k: &Key) -> bool {
        let n = self.row_count;
        if n <= 0 {
            return false;
        }
        let page = ((self.viewport(cx, id).h / self.row_h()) as i32 - 1).max(1);
        let cur = self.cursor_row;
        let to = match k.name.as_str() {
            "Down" => (n - 1).min(cur + 1),
            "Up" => (cur - 1).max(0),
            "PageDown" => (n - 1).min(cur + page),
            "PageUp" => (cur - page).max(0),
            "Home" => 0,
            "End" => n - 1,
            "Enter" => {
                if cur < 0 {
                    return false;
                }
                self.reveal_row(cx, id, cur);
                self.select_row(cx, id, cur);
                self.do_activate_row(cx, id, cur);
                return true;
            }
            "Right" => {
                if !self.tree || cur < 0 {
                    return false;
                }
                if self.meta.get(&cur).is_some_and(|m| m.expandable && !m.expanded) {
                    self.toggle_row(cx, id, cur);
                    return true;
                }
                (n - 1).min(cur + 1)
            }
            "Left" => {
                if !self.tree || cur < 0 {
                    return false;
                }
                let (expandable, expanded, depth) =
                    self.meta.get(&cur).map(|m| (m.expandable, m.expanded, m.depth)).unwrap_or((false, false, 0));
                if expandable && expanded {
                    self.toggle_row(cx, id, cur);
                    return true;
                }
                let mut p = cur - 1;
                while p >= 0 && self.meta.get(&p).map(|m| m.depth).unwrap_or(0) >= depth {
                    p -= 1;
                }
                if p < 0 {
                    return true;
                }
                p
            }
            _ => return false,
        };
        self.cursor_row = to.max(0);
        self.reveal_row(cx, id, self.cursor_row);
        self.select_row(cx, id, self.cursor_row);
        true
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32, detail: i32) {
        if self.thumb_down(cx, id, x, y) {
            return;
        }
        let b = cx.bounds(id);
        if y < b.y + tbl_header_h() {
            let div = self.divider_at(cx, id, x, y);
            if div >= 0 {
                self.col_drag_idx = div;
                self.col_drag_x = x;
                self.col_drag_w = self.widths[div as usize];
                return;
            }
            let mut cx_ = b.x - self.scroll_x;
            for i in 0..self.columns.len() {
                cx_ += self.widths[i];
                if x < cx_ {
                    let key = self.columns[i].key.clone();
                    let asc = if self.sort_key == key { &*self.sort_dir != "asc" } else { true };
                    self.sort_key = key.clone();
                    self.sort_dir = if asc { ASC.clone() } else { DESC.clone() };
                    cx.invalidate_widget(id);
                    if let Some(f) = self.on_sort.clone() {
                        f(cx, &key, asc);
                    }
                    return;
                }
            }
            return;
        }
        let row = self.row_at(cx, id, y);
        if row < 0 {
            return;
        }
        if self.tree {
            if let Some(m) = self.meta.get(&row).filter(|m| m.expandable) {
                let gx = b.x - self.scroll_x + tbl_cell_pad() + m.depth as f32 * TREE_INDENT;
                if x >= gx - 4.0 && x < gx + TREE_GLYPH_W {
                    self.last_down_row = -1;
                    self.toggle_row(cx, id, row);
                    return;
                }
            }
        }
        let ci = self.col_index_at(cx, id, x);
        if ci >= 0 {
            let ci = ci as usize;
            let kind = self.columns[ci].kind;
            if matches!(kind, CellKind::Button | CellKind::Checkbox) && self.cache.contains_key(&row) {
                self.last_down_row = -1;
                let col_key = self.columns[ci].key.clone();
                let row_key = self.row_key_of(row);
                if kind == CellKind::Button {
                    if let Some(f) = self.on_cell_activate.clone() {
                        f(cx, row, &row_key, &col_key, "");
                    }
                    return;
                }
                let cells = self.cache.get_mut(&row).expect("checked above");
                let next: &'static str = if cells.get(ci).is_some_and(|c| cell_truthy(c)) { "false" } else { "true" };
                while cells.len() <= ci {
                    cells.push(EMPTY.clone());
                }
                cells[ci] = Arc::from(next);
                cx.invalidate_widget(id);
                if let Some(f) = self.on_cell_activate.clone() {
                    f(cx, row, &row_key, &col_key, next);
                }
                return;
            }
        }
        let dbl = detail == 2 && row == self.last_down_row;
        self.last_down_row = row;
        self.select_row(cx, id, row);
        if dbl {
            self.do_activate_row(cx, id, row);
        }
    }

    fn on_pointer_drag(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        if self.col_drag_idx >= 0 {
            let i = self.col_drag_idx as usize;
            let key = self.columns[i].key.clone();
            let w = self.header_min_w(cx, i).max(self.col_drag_w + (x - self.col_drag_x));
            self.col_overrides.insert(key, w);
            cx.invalidate_widget(id);
            return;
        }
        self.thumb_drag(cx, id, x, y);
    }

    fn on_pointer_up(&mut self, cx: &mut Ui, id: WidgetId, _x: f32, _y: f32) {
        if self.col_drag_idx >= 0 {
            let key = self.columns[self.col_drag_idx as usize].key.clone();
            self.col_drag_idx = -1;
            if let (Some(&w), Some(f)) = (self.col_overrides.get(&key), self.on_col_resize.clone()) {
                f(cx, &key, ((w + 0.5) as i32) as f32);
            }
            return;
        }
        self.thumb_up(cx, id);
    }

    fn on_pointer_hover(&mut self, cx: &mut Ui, id: WidgetId, x: f32, y: f32) {
        let div = self.divider_at(cx, id, x, y);
        if div != self.hover_divider {
            self.hover_divider = div;
            cx.invalidate_widget(id);
        }
        let row = if y >= cx.bounds(id).y + tbl_header_h() { self.row_at(cx, id, y) } else { -1 };
        if row != self.hover_row {
            self.hover_row = row;
            cx.invalidate_widget(id);
        }
    }

    fn on_hover_change(&mut self, cx: &mut Ui, id: WidgetId, h: bool) {
        if !h && self.hover_row != -1 {
            self.hover_row = -1;
            cx.invalidate_widget(id);
        }
    }

    fn is_scroll_target(&self) -> bool {
        true
    }
    fn scrollable(&self, cx: &Ui, id: WidgetId) -> bool {
        self.max_scroll(self.viewport(cx, id)) > 0.5
    }
    fn scrollable_x(&self, cx: &Ui, id: WidgetId) -> bool {
        self.max_scroll_x(self.viewport(cx, id)) > 0.5
    }
    fn scroll_by(&mut self, cx: &mut Ui, id: WidgetId, dy: f32) {
        let v = self.viewport(cx, id);
        let next = (self.scroll_y + dy).max(0.0).min(self.max_scroll(v));
        if next != self.scroll_y {
            self.scroll_y = next;
            cx.invalidate_widget(id);
        }
    }
    fn scroll_by_x(&mut self, cx: &mut Ui, id: WidgetId, dx: f32) {
        let v = self.viewport(cx, id);
        let next = (self.scroll_x + dx).max(0.0).min(self.max_scroll_x(v));
        if next != self.scroll_x {
            self.scroll_x = next;
            cx.invalidate_widget(id);
        }
    }
    fn scroll_y(&self) -> f32 {
        self.scroll_y
    }

    fn activate_row(&mut self, cx: &mut Ui, id: WidgetId, row: i32) -> bool {
        self.select_row(cx, id, row);
        true
    }
}

fn weight_or_1(w: f32) -> f32 {
    if w == 0.0 {
        1.0
    } else {
        w
    }
}

fn cell_truthy(v: &str) -> bool {
    matches!(v, "true" | "1" | "yes")
}

/// Go strconv.ParseFloat(v, 32), clamped to [0, 1]; errors and negatives are 0.
fn parse_cell_float(v: &str) -> f32 {
    match v.parse::<f32>() {
        Ok(f) if f.is_nan() => 0.0, // Go: NaN fails `f < 0`, then min(1, NaN) is NaN and paints nothing
        Ok(f) if f >= 0.0 => f.min(1.0),
        _ => 0.0,
    }
}

fn paint_disclosure(dl: &mut DisplayList, x: f32, cy: f32, open: bool) {
    let c = color(T::InkDim);
    for i in 0..5 {
        let s = (9 - 2 * i) as f32;
        let r = if open {
            Rect::new(x + (9.0 - s) / 2.0, cy - 3.0 + i as f32, s, 1.0)
        } else {
            Rect::new(x + i as f32, cy - s / 2.0, 1.0, s)
        };
        dl.fill(r, c, Default::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::fake_ui;
    use caution_gfx::CmdKind;
    use std::cell::RefCell;

    fn col(key: &str, title: &str) -> TableColumn {
        TableColumn { key: key.into(), title: title.into(), ..Default::default() }
    }

    fn table(n: i32) -> (Ui, WidgetId) {
        let mut u = fake_ui();
        let mut t = TableView::new();
        t.set_columns(vec![col("name", "Name"), col("size", "Size")]);
        t.row_count = n;
        let id = u.create_with(t, TableView::core());
        u.set_root(id);
        u.set_bounds(id, Rect::new(0.0, 0.0, 400.0, 32.0 + 28.0 * 10.0));
        u.with_widget(id, |w, cx| w.layout_children(cx, id));
        (u, id)
    }

    fn with<R>(u: &mut Ui, id: WidgetId, f: impl FnOnce(&mut TableView, &mut Ui) -> R) -> R {
        u.with::<TableView, R>(id, f).unwrap()
    }

    fn row(cells: &[&str]) -> Vec<Arc<str>> {
        cells.iter().map(|c| Arc::from(*c)).collect()
    }

    fn paint(u: &mut Ui, id: WidgetId) -> DisplayList {
        let mut dl = DisplayList::new();
        u.with_widget(id, |w, cx| w.paint_self(cx, id, &mut dl));
        dl
    }

    #[test]
    fn widths_share_free_space() {
        let (mut u, id) = table(0);
        let w = with(&mut u, id, |t, cx| {
            t.col_widths(cx, id);
            t.widths.clone()
        });
        assert_eq!(w, vec![200.0, 200.0]);
        let w = with(&mut u, id, |t, cx| {
            t.col_overrides.insert("name".into(), 150.0);
            t.col_widths(cx, id);
            t.widths.clone()
        });
        assert_eq!(w, vec![150.0, 250.0]);
    }

    #[test]
    fn virtualises_rows() {
        let (mut u, id) = table(100_000);
        let ranges = Rc::new(RefCell::new(vec![]));
        let r2 = ranges.clone();
        with(&mut u, id, |t, cx| {
            let rows: Vec<_> = (0..40).map(|i| row(&[&format!("r{i}"), "1"])).collect();
            t.apply_rows(cx, id, 0, rows, vec![], true);
            t.on_visible_range = Some(Rc::new(move |_, s, e| r2.borrow_mut().push((s, e))));
        });
        let dl = paint(&mut u, id);
        let texts = dl.cmds.iter().filter(|c| c.kind == CmdKind::Text).count();
        // 2 headers + 11 visible rows (0..=10) × 2 columns
        assert_eq!(texts, 2 + 11 * 2);
        assert_eq!(*ranges.borrow(), vec![(0, 22)]);
        // unloaded rows paint placeholders, not text
        with(&mut u, id, |t, _| t.scroll_y = 28.0 * 500.0);
        let dl = paint(&mut u, id);
        assert_eq!(dl.cmds.iter().filter(|c| c.kind == CmdKind::Text).count(), 2);
    }

    #[test]
    fn sort_click_toggles() {
        let (mut u, id) = table(3);
        let got = Rc::new(RefCell::new(vec![]));
        let g2 = got.clone();
        with(&mut u, id, |t, _| t.on_sort = Some(Rc::new(move |_, k, asc| g2.borrow_mut().push((k.to_string(), asc)))));
        u.with_widget(id, |w, cx| {
            w.on_pointer_down(cx, id, 20.0, 10.0, 1);
            w.on_pointer_down(cx, id, 20.0, 10.0, 1);
            w.on_pointer_down(cx, id, 300.0, 10.0, 1);
        });
        assert_eq!(*got.borrow(), vec![("name".into(), true), ("name".into(), false), ("size".into(), true)]);
        assert_eq!(&*u.downcast::<TableView>(id).unwrap().sort_dir, "asc");
    }

    #[test]
    fn column_resize_drag() {
        let (mut u, id) = table(3);
        let got = Rc::new(RefCell::new(vec![]));
        let g2 = got.clone();
        with(&mut u, id, |t, _| t.on_col_resize = Some(Rc::new(move |_, k, w| g2.borrow_mut().push((k.to_string(), w)))));
        u.with_widget(id, |w, cx| {
            w.on_pointer_hover(cx, id, 200.0, 10.0);
            assert_eq!(w.cursor(cx, id), "col-resize");
            w.on_pointer_down(cx, id, 201.0, 10.0, 1);
            w.on_pointer_drag(cx, id, 231.3, 10.0);
            w.on_pointer_up(cx, id, 231.3, 10.0);
        });
        assert_eq!(*got.borrow(), vec![("name".into(), 230.0)]);
    }

    #[test]
    fn select_and_double_click_activate() {
        let (mut u, id) = table(5);
        let log = Rc::new(RefCell::new(vec![]));
        let (l1, l2) = (log.clone(), log.clone());
        with(&mut u, id, |t, cx| {
            t.key_col = 0;
            t.apply_rows(cx, id, 0, (0..5).map(|i| row(&[&format!("k{i}"), "x"])).collect(), vec![], true);
            t.on_row_select = Some(Rc::new(move |_, r, k| l1.borrow_mut().push(format!("sel {r} {k}"))));
            t.on_row_activate = Some(Rc::new(move |_, r, k| l2.borrow_mut().push(format!("act {r} {k}"))));
        });
        let y = 32.0 + 28.0 * 2.0 + 5.0;
        u.with_widget(id, |w, cx| {
            w.on_pointer_down(cx, id, 50.0, y, 1);
            w.on_pointer_down(cx, id, 50.0, y, 2);
            assert!(w.on_key(cx, id, &Key::named("Down")));
        });
        assert_eq!(*log.borrow(), vec!["sel 2 k2", "sel 2 k2", "act 2 k2", "sel 3 k3"]);
        assert_eq!(&*u.downcast::<TableView>(id).unwrap().selected_key, "k3");
    }

    #[test]
    fn tree_keys() {
        let (mut u, id) = table(4);
        let toggled = Rc::new(RefCell::new(vec![]));
        let t2 = toggled.clone();
        with(&mut u, id, |t, cx| {
            t.tree = true;
            let meta = vec![
                RowMeta { key: "a".into(), depth: 0, expandable: true, expanded: true },
                RowMeta { key: "a/1".into(), depth: 1, ..Default::default() },
                RowMeta { key: "a/2".into(), depth: 1, ..Default::default() },
                RowMeta { key: "b".into(), depth: 0, expandable: true, expanded: false },
            ];
            t.apply_rows(cx, id, 0, (0..4).map(|_| row(&["x"])).collect(), meta, true);
            t.on_toggle = Some(Rc::new(move |_, _, k| t2.borrow_mut().push(k.to_string())));
            t.cursor_row = 2;
            t.on_key(cx, id, &Key::named("Left"));
            assert_eq!(t.cursor_row, 0, "left from a leaf goes to its parent");
            assert_eq!(&*t.selected_key, "a");
            t.on_key(cx, id, &Key::named("Left"));
            t.cursor_row = 3;
            t.on_key(cx, id, &Key::named("Right"));
            // clicking the disclosure toggles instead of selecting
            t.on_pointer_down(cx, id, 14.0, 32.0 + 28.0 * 3.0 + 5.0, 1);
        });
        assert_eq!(*toggled.borrow(), vec!["a", "b", "b"]);
    }

    #[test]
    fn checkbox_cells_toggle() {
        let (mut u, id) = table(1);
        let got = Rc::new(RefCell::new(vec![]));
        let g2 = got.clone();
        with(&mut u, id, |t, cx| {
            let mut cols = t.columns().to_vec();
            cols[1].kind = CellKind::Checkbox;
            t.set_columns(cols);
            t.apply_rows(cx, id, 0, vec![row(&["a"])], vec![], true);
            t.on_cell_activate = Some(Rc::new(move |_, r, _, c, v| g2.borrow_mut().push(format!("{r} {c} {v}"))));
            t.on_pointer_down(cx, id, 250.0, 40.0, 1);
            t.on_pointer_down(cx, id, 250.0, 40.0, 1);
        });
        assert_eq!(*got.borrow(), vec!["0 size true", "0 size false"]);
    }

    #[test]
    fn progress_parse() {
        assert_eq!(parse_cell_float("0.5"), 0.5);
        assert_eq!(parse_cell_float("3"), 1.0);
        assert_eq!(parse_cell_float("-1"), 0.0);
        assert_eq!(parse_cell_float("nan"), 0.0);
        assert_eq!(parse_cell_float("x"), 0.0);
    }

    #[test]
    fn evicts_far_rows() {
        let (mut u, id) = table(10_000);
        with(&mut u, id, |t, cx| {
            for start in (0..3000).step_by(500) {
                t.apply_rows(cx, id, start, (0..500).map(|_| row(&["x"])).collect(), vec![], false);
            }
            assert!(t.cache.len() <= MAX_CACHED_ROWS, "{}", t.cache.len());
            assert!(t.cache.contains_key(&0));
        });
    }

    #[test]
    fn thumb_drag_scrolls() {
        let (mut u, id) = table(1000);
        u.with_widget(id, |w, cx| {
            // viewport 32..312, thumb at the right gutter
            w.on_pointer_down(cx, id, 395.0, 32.0 + 4.0 + 2.0, 1);
            w.on_pointer_drag(cx, id, 395.0, 312.0);
            w.on_pointer_up(cx, id, 395.0, 312.0);
        });
        let t = u.downcast::<TableView>(id).unwrap();
        assert_eq!(t.scroll_y, 1000.0 * 28.0 - 280.0);
    }

    #[test]
    fn semantics_rows() {
        let (mut u, id) = table(3);
        with(&mut u, id, |t, cx| t.apply_rows(cx, id, 0, vec![row(&["a", "1"]), row(&["b", "2"])], vec![], true));
        let s = u.semantics_of(id).unwrap();
        assert_eq!(s.label, "table (Name, Size), 3 rows");
        assert_eq!(s.rows.len(), 2);
        assert_eq!(s.rows[1].label, "b · 2");
    }
}
