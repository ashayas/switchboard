//! Port of terminal/ui/extras.go: ShaderPane, ImageView, and Select.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use caution_gfx::{self as gfx, Clock, Corners, DisplayList, Fit, Font, FontOpts, Rect, RectOpts, Uniforms};

use crate::metrics::metrics;
use crate::semantics::{Role, Semantic};
use crate::theme::{color, T};
use crate::ui::Ui;
use crate::widget::{paint_focus_ring, IdCallback, Key, Size, Widget, WidgetId};
use crate::widgets::{ceil32, paint_check};

fn empty_str() -> Arc<str> {
    static EMPTY: OnceLock<Arc<str>> = OnceLock::new();
    EMPTY.get_or_init(|| Arc::from("")).clone()
}

// ---------------------------------------------------------------------------
// ShaderPane

pub struct ShaderPane {
    pub frag: Arc<str>,
    pub uniforms: BTreeMap<String, f32>,
    pub animate: bool,
    clock: Arc<Mutex<Clock>>,
    cached_uniforms: Uniforms,
}

impl Default for ShaderPane {
    fn default() -> Self {
        Self::new()
    }
}

impl ShaderPane {
    pub fn new() -> Self {
        Self {
            frag: empty_str(),
            uniforms: BTreeMap::new(),
            animate: false,
            clock: Arc::new(Mutex::new(Clock::default())),
            cached_uniforms: Uniforms::new(),
        }
    }

    fn sync_uniforms(&mut self) -> Uniforms {
        let same = self.cached_uniforms.len() == self.uniforms.len()
            && self
                .cached_uniforms
                .iter()
                .zip(self.uniforms.iter())
                .all(|((ck, cv), (k, v))| &**ck == k.as_str() && cv.to_bits() == v.to_bits());
        if !same {
            self.cached_uniforms.clear();
            for (k, &v) in &self.uniforms {
                self.cached_uniforms.push((Arc::from(k.as_str()), v));
            }
        }
        self.cached_uniforms.clone()
    }
}

impl Widget for ShaderPane {
    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        if self.frag.is_empty() {
            return;
        }
        let clock = self.uniforms.contains_key(caution_wire::U_RATE).then(|| Arc::clone(&self.clock));
        let fps = self.uniforms.get(caution_wire::U_FPS).copied().unwrap_or(0.0);
        let uniforms = self.sync_uniforms();
        dl.clocked_shader_quad(cx.bounds(id), self.frag.clone(), uniforms, self.animate, fps, clock);
    }
}

// ---------------------------------------------------------------------------
// ImageView

const MAX_WAITING_FRAMES: usize = 8;

pub struct ImageView {
    pub src: Arc<str>,
    pub fit: Fit,
    pub radius: Corners,
    pub alt: String,

    shown: Arc<str>,
    waiting: Vec<Arc<str>>,
}

impl Default for ImageView {
    fn default() -> Self {
        Self::new()
    }
}

impl ImageView {
    pub fn new() -> Self {
        Self {
            src: empty_str(),
            fit: Fit::Contain,
            radius: Corners::default(),
            alt: String::new(),
            shown: empty_str(),
            waiting: Vec::new(),
        }
    }
}

impl Widget for ImageView {
    fn semantics(&self, _cx: &Ui, _id: WidgetId) -> Option<Semantic> {
        if self.alt.is_empty() {
            return None;
        }
        Some(Semantic { role: Role::Image, label: self.alt.clone(), ..Default::default() })
    }

    // keep drawing the last decoded frame until the next one is ready
    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let mut src = self.src.clone();
        if !src.is_empty() && !self.shown.is_empty() && src != self.shown && cx.image_ready.is_some() {
            if self.waiting.last().is_none_or(|last| *last != src) {
                self.waiting.push(src);
                if self.waiting.len() > MAX_WAITING_FRAMES {
                    self.waiting.remove(0);
                }
            }
            src = self.shown.clone();
            if let Some(ready) = cx.image_ready.as_mut() {
                for i in (0..self.waiting.len()).rev() {
                    if ready(&self.waiting[i]) {
                        src = self.waiting[i].clone();
                        self.waiting.drain(..=i);
                        break;
                    }
                }
            }
        } else {
            self.waiting.clear();
        }
        self.shown = src.clone();
        if !src.is_empty() {
            dl.image(cx.bounds(id), src, self.fit, self.radius);
        }
    }
}

// ---------------------------------------------------------------------------
// Select

pub static SELECT_FONT: LazyLock<Font> = LazyLock::new(|| gfx::new_font(13.0, FontOpts::default()));

const SEL_PAD: f32 = 6.0;
const SEL_CHEVRON_W: f32 = 24.0;

pub struct Select {
    pub options: Vec<Arc<str>>,
    pub selected: i32,
    pub on_select: Option<IdCallback>,

    hovered: bool,
    popup: Option<WidgetId>,
}

impl Default for Select {
    fn default() -> Self {
        Self::new()
    }
}

impl Select {
    pub fn new() -> Self {
        Self { options: Vec::new(), selected: -1, on_select: None, hovered: false, popup: None }
    }

    pub fn value(&self) -> Arc<str> {
        if self.selected >= 0 && (self.selected as usize) < self.options.len() {
            self.options[self.selected as usize].clone()
        } else {
            empty_str()
        }
    }

    pub fn pick(&mut self, cx: &mut Ui, id: WidgetId, i: i32) {
        if i != self.selected {
            self.selected = i;
            cx.widget_sound(id, "select");
            if let Some(f) = self.on_select.clone() {
                f(cx, i);
            }
        }
        cx.dismiss_overlay();
        cx.invalidate_widget(id);
    }

    pub fn toggle(&mut self, cx: &mut Ui, id: WidgetId) {
        if self.options.is_empty() {
            return;
        }
        if let Some(ov) = cx.overlay {
            if cx.downcast::<SelectPopup>(ov).is_some_and(|p| p.owner == id) {
                cx.close_overlay();
                if let Some(old) = self.popup.take() {
                    cx.remove(old);
                }
                return;
            }
        }
        if let Some(old) = self.popup.take() {
            if cx.overlay != Some(old) {
                cx.remove(old);
            }
        }
        let b = cx.bounds(id);
        let mut w = b.w;
        for o in &self.options {
            w = w.max(cx.measure(&SELECT_FONT, o).width + 40.0);
        }
        let mx = metrics();
        let h = self.options.len() as f32 * mx.row_height + SEL_PAD * 2.0;
        let mut y = b.y + b.h + 4.0;
        if y + h > cx.view_h() - 8.0 {
            y = 8.0f32.max(b.y - 4.0 - h);
        }
        let pop = cx.create(SelectPopup { owner: id, hover_row: -1 });
        cx.set_bounds(pop, gfx::r(b.x, y, w, h));
        self.popup = Some(pop);
        cx.open_overlay(pop);
        cx.widget_sound(id, "open");
    }
}

fn paint_chevron(dl: &mut DisplayList, b: Rect) {
    let cx = (b.x + b.w - 15.0).floor();
    let cy = (b.y + b.h / 2.0).floor();
    let ink_dim = color(T::InkDim);
    for i in 0..5 {
        let w = (9 - 2 * i) as f32;
        dl.fill(gfx::r(cx - w / 2.0, cy - 3.0 + i as f32, w, 1.0), ink_dim, Corners::default());
    }
}

impl Widget for Select {
    fn intrinsic_size(&mut self, cx: &mut Ui, _id: WidgetId) -> Size {
        let mut w: f32 = 0.0;
        for o in &self.options {
            w = w.max(cx.measure(&SELECT_FONT, o).width);
        }
        let mx = metrics();
        Size { w: ceil32(w) + mx.space_pad * 2.0 + SEL_CHEVRON_W, h: mx.control_height }
    }

    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }

    fn focusable(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let b = cx.bounds(id);
        let mx = metrics();
        if cx.show_focus_ring(id) {
            paint_focus_ring(dl, b, mx.radius_control);
        }
        let mut bg = color(T::Control);
        if self.hovered {
            bg = gfx::mix(bg, gfx::WHITE, 0.06);
        }
        dl.rect(
            b,
            bg,
            RectOpts {
                radius: gfx::corner_radius(mx.radius_control),
                border_width: mx.border_width,
                border_color: Some(color(T::ControlEdge)),
            },
        );
        let val = self.value();
        let m = cx.measure(&SELECT_FONT, &val);
        dl.push_clip(gfx::r(b.x, b.y, b.w - SEL_CHEVRON_W, b.h));
        dl.text(
            val,
            b.x + mx.space_pad,
            b.y + (b.h - (m.ascent + m.descent)) / 2.0,
            SELECT_FONT.clone(),
            color(T::Ink),
        );
        dl.pop_clip();
        paint_chevron(dl, b);
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, _x: f32, _y: f32, _detail: i32) {
        self.toggle(cx, id);
    }

    fn on_key(&mut self, cx: &mut Ui, id: WidgetId, k: &Key) -> bool {
        if k.name == " " || k.name == "Enter" {
            self.toggle(cx, id);
            return true;
        }
        false
    }

    fn activate(&mut self, cx: &mut Ui, id: WidgetId) {
        self.toggle(cx, id);
    }

    fn on_hover_change(&mut self, cx: &mut Ui, id: WidgetId, hovered: bool) {
        self.hovered = hovered;
        cx.invalidate_widget(id);
    }
}

struct SelectPopup {
    owner: WidgetId,
    hover_row: i32,
}

impl SelectPopup {
    fn row_at(&self, cx: &Ui, id: WidgetId, y: f32) -> i32 {
        let Some(owner) = cx.downcast::<Select>(self.owner) else { return -1 };
        let b = cx.bounds(id);
        let i = ((y - b.y - SEL_PAD) / metrics().row_height) as i32;
        if i >= 0 && (i as usize) < owner.options.len() {
            i
        } else {
            -1
        }
    }
}

impl Widget for SelectPopup {
    fn interactive(&self, _cx: &Ui, _id: WidgetId) -> bool {
        true
    }

    fn paint_self(&mut self, cx: &mut Ui, id: WidgetId, dl: &mut DisplayList) {
        let Some(owner) = cx.downcast::<Select>(self.owner) else { return };
        let b = cx.bounds(id);
        let mx = metrics();
        dl.shadow(b, gfx::with_alpha(gfx::BLACK, 0.45), 24.0, gfx::corner_radius(mx.radius_popover), 0.0, 10.0);
        dl.rect(
            b,
            color(T::Panel),
            RectOpts {
                radius: gfx::corner_radius(mx.radius_popover),
                border_width: mx.border_width,
                border_color: Some(color(T::Edge)),
            },
        );
        let accent = color(T::Accent);
        let ink = color(T::Ink);
        for (i, opt) in owner.options.iter().enumerate() {
            let idx = i as i32;
            let y = b.y + SEL_PAD + i as f32 * mx.row_height;
            if idx == self.hover_row {
                dl.fill(
                    gfx::r(b.x + 4.0, y, b.w - 8.0, mx.row_height),
                    gfx::with_alpha(accent, 0.25),
                    gfx::corner_radius(mx.radius_control),
                );
            }
            let m = cx.measure(&SELECT_FONT, opt);
            dl.text(
                opt.clone(),
                b.x + 26.0,
                y + (mx.row_height - (m.ascent + m.descent)) / 2.0,
                SELECT_FONT.clone(),
                ink,
            );
            if idx == owner.selected {
                paint_check(dl, b.x + 14.0, y + mx.row_height / 2.0, accent);
            }
        }
    }

    fn on_pointer_down(&mut self, cx: &mut Ui, id: WidgetId, _x: f32, y: f32, _detail: i32) {
        let i = self.row_at(cx, id, y);
        if i >= 0 {
            let owner = self.owner;
            cx.with::<Select, _>(owner, |s, cx| s.pick(cx, owner, i));
        }
    }

    fn on_pointer_hover(&mut self, cx: &mut Ui, id: WidgetId, _x: f32, y: f32) {
        let i = self.row_at(cx, id, y);
        if i != self.hover_row {
            self.hover_row = i;
            cx.invalidate_widget(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::reset_metrics;
    use crate::testutil::*;
    use crate::widgets::{Button, Checkbox, Label, Panel};
    use caution_gfx::CmdKind;
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};
    use std::rc::Rc;

    fn anim_scene(u: &mut Ui) -> (WidgetId, WidgetId, WidgetId) {
        let root = u.create(Panel::new());
        let mut pane = ShaderPane::new();
        pane.frag = Arc::from("vec4 effect(vec2 uv) { return vec4(fract(u_time), uv, 1.0); }");
        pane.animate = true;
        let pane_id = u.create(pane);
        u.core_mut(pane_id).unwrap().frame = Some(gfx::r(10.0, 10.0, 120.0, 90.0));
        u.add(root, pane_id);

        let label = Label::new("tick 0", gfx::new_font(13.0, FontOpts::default()), None);
        let label_id = u.create(label);
        u.core_mut(label_id).unwrap().frame = Some(gfx::r(10.0, 200.0, 120.0, 18.0));
        u.add(root, label_id);
        (root, pane_id, label_id)
    }

    // ---- animation_test.go ----

    #[test]
    fn spliced_animation() {
        let mut u = fake_ui();
        let (root, _, label_id) = anim_scene(&mut u);
        u.root = Some(root);

        assert!(u.build_frame(400.0, 300.0).wants_animation(), "first frame must want animation");

        u.downcast_mut::<Label>(label_id).unwrap().text = "tick 1".into();
        u.invalidate_widget(label_id);
        let second = u.build_frame(400.0, 300.0);
        let wants = second.wants_animation();
        let plan = gfx::plan_damage(second, gfx::r(0.0, 0.0, 400.0, 300.0));

        assert!(u.reused() > 0, "nothing was spliced, so this test proves nothing");
        assert!(wants, "a spliced animated pane stopped asking for frames");
        assert!(!plan.rects.is_empty(), "the spliced pane produced no animation damage");
    }

    #[test]
    fn clean_frame_animation() {
        let mut u = fake_ui();
        let (root, _, _) = anim_scene(&mut u);
        u.root = Some(root);
        u.build_frame(400.0, 300.0);

        for i in 0..3 {
            let dl = u.build_frame(400.0, 300.0);
            assert!(dl.wants_animation(), "quiet frame {} stopped asking for animation", i + 1);
        }
    }

    #[test]
    fn static_scene() {
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        let lbl = u.create(Label::new("still", gfx::new_font(13.0, FontOpts::default()), None));
        u.add(root, lbl);
        u.root = Some(root);
        for i in 0..3 {
            let dl = u.build_frame(400.0, 300.0);
            assert!(!dl.wants_animation(), "frame {} asked for animation in a still scene", i + 1);
        }
    }

    // ---- ShaderPane details ----

    #[test]
    fn shader_pane_uniforms_fps_and_clock() {
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        let pane_id = u.create(ShaderPane::new());
        u.core_mut(pane_id).unwrap().frame = Some(gfx::r(10.0, 20.0, 100.0, 80.0));
        u.add(root, pane_id);
        u.root = Some(root);

        // Empty frag emits no ShaderQuad
        let dl = u.build_frame(400.0, 300.0);
        assert_eq!(count(&dl.cmds, CmdKind::ShaderQuad), 0);

        // Frag without u_rate emits no clock
        {
            let sp = u.downcast_mut::<ShaderPane>(pane_id).unwrap();
            sp.frag = Arc::from("vec4 effect(vec2 uv) { return vec4(1.0); }");
            sp.animate = true;
            sp.uniforms.insert(caution_wire::U_FPS.into(), 30.0);
            sp.uniforms.insert("u_gain".into(), 0.75);
        }
        u.invalidate_widget(pane_id);
        let dl = u.build_frame(400.0, 300.0);
        let sq = dl.cmds.iter().find(|c| c.kind == CmdKind::ShaderQuad).expect("shader quad");
        assert_eq!(sq.rect, gfx::r(10.0, 20.0, 100.0, 80.0));
        assert!(sq.animated);
        assert_eq!(sq.fps, 30.0);
        assert!(sq.clock.is_none());
        assert!(sq.uniforms.iter().any(|(k, v)| &**k == "u_gain" && *v == 0.75));

        // Adding u_rate + u_rateEase attaches the pane's shared Clock across frames
        {
            let sp = u.downcast_mut::<ShaderPane>(pane_id).unwrap();
            sp.uniforms.insert(caution_wire::U_RATE.into(), 2.0);
            sp.uniforms.insert(caution_wire::U_RATE_EASE.into(), 0.5);
        }
        u.invalidate_widget(pane_id);
        let clk1 = {
            let dl = u.build_frame(400.0, 300.0);
            let sq = dl.cmds.iter().find(|c| c.kind == CmdKind::ShaderQuad).unwrap();
            assert!(sq.uniforms.iter().any(|(k, v)| &**k == caution_wire::U_RATE && *v == 2.0));
            assert!(sq.uniforms.iter().any(|(k, v)| &**k == caution_wire::U_RATE_EASE && *v == 0.5));
            sq.clock.clone().expect("clock present when u_rate set")
        };

        // Mutating a uniform still emits the exact same Clock instance
        {
            let sp = u.downcast_mut::<ShaderPane>(pane_id).unwrap();
            sp.uniforms.insert(caution_wire::U_RATE.into(), 4.0);
        }
        u.invalidate_widget(pane_id);
        let dl = u.build_frame(400.0, 300.0);
        let sq = dl.cmds.iter().find(|c| c.kind == CmdKind::ShaderQuad).unwrap();
        let clk2 = sq.clock.clone().expect("clock still present");
        assert!(Arc::ptr_eq(&clk1, &clk2), "ShaderPane must keep a stable Clock identity");
        assert!(sq.uniforms.iter().any(|(k, v)| &**k == caution_wire::U_RATE && *v == 4.0));
    }

    // ---- ImageView: semantics (host_test.go) & frame-holding ----

    #[test]
    fn image_semantics() {
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        let lbl = u.create(Label::new("hi", gfx::new_font(13.0, FontOpts::default()), None));
        let empty_panel = u.create(Panel::new());
        let btn = u.create(Button::new("go"));
        let mut cb = Checkbox::new("opt");
        cb.checked = true;
        let cb_id = u.create(cb);
        let img_no_alt = u.create(ImageView::new());
        let mut img_alt = ImageView::new();
        img_alt.alt = "diagram".into();
        let img_alt_id = u.create(img_alt);

        for id in [lbl, empty_panel, btn, cb_id, img_no_alt, img_alt_id] {
            u.add(root, id);
        }
        u.root = Some(root);
        layout(&mut u, root, 400.0, 300.0);

        let nodes = u.semantics();
        let roles: Vec<Role> = nodes.iter().map(|n| n.semantic.role).collect();
        assert_eq!(roles, vec![Role::Text, Role::Button, Role::Checkbox, Role::Image]);
        assert_eq!(nodes[3].semantic.label, "diagram");
    }

    #[test]
    fn image_fit_radius_and_ready_hold() {
        let mut u = fake_ui();
        let ready_set: Rc<RefCell<HashSet<String>>> = Rc::new(RefCell::new(HashSet::new()));
        let ready_ref = ready_set.clone();
        u.image_ready = Some(Box::new(move |src| ready_ref.borrow().contains(src)));

        let root = u.create(Panel::new());
        let mut img = ImageView::new();
        assert_eq!(img.fit, Fit::Contain);
        img.fit = Fit::Cover;
        img.radius = gfx::corner_radius(6.0);
        let img_id = u.create(img);
        u.core_mut(img_id).unwrap().frame = Some(gfx::r(0.0, 0.0, 200.0, 100.0));
        u.add(root, img_id);
        u.root = Some(root);

        // Empty src draws nothing
        let dl = u.build_frame(400.0, 300.0);
        assert_eq!(count(&dl.cmds, CmdKind::Image), 0);

        // First frame draws even if not yet ready (kicks off decode)
        u.downcast_mut::<ImageView>(img_id).unwrap().src = Arc::from("f1");
        u.invalidate_widget(img_id);
        let dl = u.build_frame(400.0, 300.0);
        let cmd = dl.cmds.iter().find(|c| c.kind == CmdKind::Image).expect("first image");
        assert_eq!(&*cmd.src, "f1");
        assert_eq!(cmd.fit, Fit::Cover);
        assert_eq!(cmd.radii, gfx::corner_radius(6.0));

        // Second frame not ready -> keeps drawing f1
        u.downcast_mut::<ImageView>(img_id).unwrap().src = Arc::from("f2");
        u.invalidate_widget(img_id);
        let dl = u.build_frame(400.0, 300.0);
        let cmd = dl.cmds.iter().find(|c| c.kind == CmdKind::Image).unwrap();
        assert_eq!(&*cmd.src, "f1");

        // Third frame queued; f2 becomes ready while f3 is still pending -> shows f2, keeps waiting on f3
        u.downcast_mut::<ImageView>(img_id).unwrap().src = Arc::from("f3");
        ready_set.borrow_mut().insert("f2".into());
        u.invalidate_widget(img_id);
        let dl = u.build_frame(400.0, 300.0);
        assert_eq!(&*dl.cmds.iter().find(|c| c.kind == CmdKind::Image).unwrap().src, "f2");

        // f3 becomes ready -> switches to f3
        ready_set.borrow_mut().insert("f3".into());
        u.invalidate_widget(img_id);
        let dl = u.build_frame(400.0, 300.0);
        assert_eq!(&*dl.cmds.iter().find(|c| c.kind == CmdKind::Image).unwrap().src, "f3");

        // Queue more than MAX_WAITING_FRAMES (8) unready frames; oldest gets evicted
        for i in 1..=10 {
            u.downcast_mut::<ImageView>(img_id).unwrap().src = Arc::from(format!("q{i}"));
            u.invalidate_widget(img_id);
            u.build_frame(400.0, 300.0);
        }
        // Only q3..=q10 remain in waiting, so marking q1 ready does NOT switch
        ready_set.borrow_mut().insert("q1".into());
        u.invalidate_widget(img_id);
        let dl = u.build_frame(400.0, 300.0);
        assert_eq!(&*dl.cmds.iter().find(|c| c.kind == CmdKind::Image).unwrap().src, "f3");

        // Marking q10 ready switches directly to q10 and clears waiting
        ready_set.borrow_mut().insert("q10".into());
        u.invalidate_widget(img_id);
        let dl = u.build_frame(400.0, 300.0);
        assert_eq!(&*dl.cmds.iter().find(|c| c.kind == CmdKind::Image).unwrap().src, "q10");

        // Clearing src draws nothing and resets shown
        u.downcast_mut::<ImageView>(img_id).unwrap().src = Arc::from("");
        u.invalidate_widget(img_id);
        let dl = u.build_frame(400.0, 300.0);
        assert_eq!(count(&dl.cmds, CmdKind::Image), 0);
    }

    // ---- Select: sounds_test.go (TestPopoverSounds) & full interaction ----

    fn sound_ui() -> (Ui, Rc<RefCell<Vec<String>>>) {
        let mut u = fake_ui();
        let played = Rc::new(RefCell::new(Vec::<String>::new()));
        let p = played.clone();
        u.play_sound = Some(Box::new(move |src| p.borrow_mut().push(src.to_string())));
        let mut sounds = HashMap::new();
        for (k, v) in [
            ("press", "/press.wav"),
            ("toggle", "/toggle.wav"),
            ("select", "/select.wav"),
            ("open", "/open.wav"),
            ("close", "/close.wav"),
            ("type", "/type.wav"),
            ("whoosh", "/whoosh.wav"),
        ] {
            sounds.insert(k.to_string(), v.to_string());
        }
        u.set_sounds(sounds);
        (u, played)
    }

    fn want_played(played: &Rc<RefCell<Vec<String>>>, want: &[&str]) {
        let mut got = played.borrow_mut();
        let want: Vec<String> = want.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(*got, want);
        got.clear();
    }

    #[test]
    fn select_popover_sounds() {
        let (mut u, played) = sound_ui();
        let root = u.create(Panel::new());
        let mut sel = Select::new();
        sel.options = vec![Arc::from("one"), Arc::from("two")];
        let sel_id = u.create(sel);
        u.core_mut(sel_id).unwrap().frame = Some(gfx::r(10.0, 10.0, 120.0, 28.0));
        u.add(root, sel_id);
        u.root = Some(root);
        layout(&mut u, root, 400.0, 300.0);

        u.with::<Select, _>(sel_id, |s, cx| s.toggle(cx, sel_id));
        want_played(&played, &["/open.wav"]);

        u.with::<Select, _>(sel_id, |s, cx| s.pick(cx, sel_id, 1));
        want_played(&played, &["/select.wav"]);
        assert!(u.overlay.is_none());

        // Picking the already-selected index does not replay select sound
        u.with::<Select, _>(sel_id, |s, cx| s.toggle(cx, sel_id));
        want_played(&played, &["/open.wav"]);
        u.with::<Select, _>(sel_id, |s, cx| s.pick(cx, sel_id, 1));
        want_played(&played, &[]);
        assert!(u.overlay.is_none());

        u.with::<Select, _>(sel_id, |s, cx| s.toggle(cx, sel_id));
        u.with::<Select, _>(sel_id, |s, cx| s.toggle(cx, sel_id));
        want_played(&played, &["/open.wav", "/close.wav"]);

        u.with::<Select, _>(sel_id, |s, cx| s.toggle(cx, sel_id));
        played.borrow_mut().clear();
        key(&mut u, "Escape");
        want_played(&played, &["/close.wav"]);
        assert!(u.overlay.is_none());

        u.with::<Select, _>(sel_id, |s, cx| s.toggle(cx, sel_id));
        played.borrow_mut().clear();
        u.pointer_down(390.0, 290.0);
        want_played(&played, &["/close.wav"]);
        assert!(u.overlay.is_none());
    }

    #[test]
    fn select_popup_click_hover_placement_and_keyboard() {
        reset_metrics();
        let mut u = fake_ui();
        let picked = Rc::new(RefCell::new(Vec::<i32>::new()));
        let picked_cb = picked.clone();

        let root = u.create(Panel::new());
        let mut sel = Select::new();
        sel.options = vec![Arc::from("Alpha"), Arc::from("Beta"), Arc::from("Gamma")];
        sel.on_select = Some(Rc::new(move |_cx, i| picked_cb.borrow_mut().push(i)));
        let sel_id = u.create(sel);
        u.core_mut(sel_id).unwrap().frame = Some(gfx::r(20.0, 20.0, 120.0, 32.0));
        u.add(root, sel_id);
        u.root = Some(root);
        u.build_frame(400.0, 300.0);

        // Intrinsic size matches Go formula: ceil(max_w) + space_pad*2 + selChevronW
        let sz = u.intrinsic_size(sel_id);
        let mx = metrics();
        assert_eq!(sz, Size { w: (5.0f32 * 7.0).ceil() + mx.space_pad * 2.0 + SEL_CHEVRON_W, h: mx.control_height });

        // Click opens popup below the button
        click_on(&mut u, sel_id);
        let pop_id = u.overlay.expect("popup opened");
        let pop_b = u.bounds(pop_id);
        assert_eq!(pop_b.x, 20.0);
        assert_eq!(pop_b.y, 20.0 + 32.0 + 4.0);
        assert_eq!(pop_b.w, 120.0);
        assert_eq!(pop_b.h, 3.0 * mx.row_height + SEL_PAD * 2.0);

        // Hover row 1 highlights it in paint
        let row1_y = pop_b.y + SEL_PAD + mx.row_height * 1.5;
        u.pointer_move(pop_b.x + 10.0, row1_y);
        let cmds = frame(&mut u);
        let hover_color = gfx::with_alpha(color(T::Accent), 0.25);
        let hover_rects = fills_of(&cmds, hover_color);
        assert_eq!(hover_rects.len(), 1);
        assert_eq!(hover_rects[0], gfx::r(pop_b.x + 4.0, pop_b.y + SEL_PAD + mx.row_height, pop_b.w - 8.0, mx.row_height));

        // Click row 1 picks Beta and closes overlay
        click(&mut u, pop_b.x + 10.0, row1_y);
        assert!(u.overlay.is_none());
        assert_eq!(*picked.borrow(), vec![1]);
        assert_eq!(&*u.downcast::<Select>(sel_id).unwrap().value(), "Beta");

        // Keyboard Space / Enter toggles popup when focused
        u.set_focus(Some(sel_id), true);
        assert!(key(&mut u, " "));
        let pop_id = u.overlay.expect("Space opened popup");
        // Painting while open draws check mark for selected row 1 (8 fill cmds in accent)
        let cmds = frame(&mut u);
        assert_eq!(fills_of(&cmds, color(T::Accent)).len(), 8);
        assert_eq!(u.bounds(pop_id), pop_b);
        assert!(key(&mut u, "Enter"));
        assert!(u.overlay.is_none());

        // Flips above when near bottom edge of viewport
        u.core_mut(sel_id).unwrap().frame = Some(gfx::r(20.0, 260.0, 120.0, 32.0));
        u.invalidate_widget(sel_id);
        u.build_frame(400.0, 300.0);
        u.with::<Select, _>(sel_id, |s, cx| s.toggle(cx, sel_id));
        let pop_id = u.overlay.expect("flipped popup");
        let flipped = u.bounds(pop_id);
        assert_eq!(flipped.y, (260.0 - 4.0 - flipped.h).max(8.0));
    }

    #[test]
    fn select_empty_options_noop_and_no_popup_leak() {
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        let sel_id = u.create(Select::new());
        u.add(root, sel_id);
        u.root = Some(root);
        u.build_frame(400.0, 300.0);

        u.with::<Select, _>(sel_id, |s, cx| s.toggle(cx, sel_id));
        assert!(u.overlay.is_none());

        u.downcast_mut::<Select>(sel_id).unwrap().options = vec![Arc::from("A"), Arc::from("B")];
        let base_nodes = u.tree.len();
        for _ in 0..10 {
            u.with::<Select, _>(sel_id, |s, cx| s.toggle(cx, sel_id));
            key(&mut u, "Escape");
        }
        // Opening one more cleans up any previous dismissed popup slot
        u.with::<Select, _>(sel_id, |s, cx| s.toggle(cx, sel_id));
        u.with::<Select, _>(sel_id, |s, cx| s.toggle(cx, sel_id));
        assert_eq!(u.tree.len(), base_nodes);
    }

    #[test]
    fn select_paint_chevron_hover_focus_and_wide_popup() {
        reset_metrics();
        let mut u = fake_ui();
        let root = u.create(Panel::new());
        let mut sel = Select::new();
        sel.options = vec![Arc::from("ok"), Arc::from("a very long option label")];
        sel.selected = 0;
        let sel_id = u.create(sel);
        u.core_mut(sel_id).unwrap().frame = Some(gfx::r(10.0, 10.0, 80.0, 32.0));
        u.add(root, sel_id);
        u.root = Some(root);

        // Focus ring + hover tint + chevron + clipped label
        u.set_focus(Some(sel_id), true);
        u.pointer_move(20.0, 20.0);
        let cmds = frame(&mut u);

        // 5 chevron horizontal strips in InkDim
        let chevrons = fills_of(&cmds, color(T::InkDim));
        assert_eq!(chevrons.len(), 5);
        assert_eq!(chevrons[0].w, 9.0);
        assert_eq!(chevrons[4].w, 1.0);

        // Hover tint on the button rect
        let hovered_bg = gfx::mix(color(T::Control), gfx::WHITE, 0.06);
        assert_eq!(fills_of(&cmds, hovered_bg), vec![gfx::r(10.0, 10.0, 80.0, 32.0)]);

        // Selected label is painted inside clip
        assert!(text_at(&cmds, "ok").is_some());

        // Focus ring rect painted around the button
        let ring_color = gfx::with_alpha(color(T::Accent), 0.8);
        assert!(cmds.iter().any(|c| c.kind == CmdKind::Rect && c.border == ring_color));

        // Popup widens beyond button width for long option: 24 chars * 7px + 40 = 208
        u.with::<Select, _>(sel_id, |s, cx| s.toggle(cx, sel_id));
        let pop_id = u.overlay.expect("popup");
        assert_eq!(u.bounds(pop_id).w, 24.0 * 7.0 + 40.0);
    }

    #[test]
    fn image_immediate_without_ready_callback() {
        let mut u = fake_ui();
        assert!(u.image_ready.is_none());
        let root = u.create(Panel::new());
        let mut img = ImageView::new();
        img.src = Arc::from("first.png");
        img.fit = Fit::Fill;
        let img_id = u.create(img);
        u.core_mut(img_id).unwrap().frame = Some(gfx::r(0.0, 0.0, 64.0, 64.0));
        u.add(root, img_id);
        u.root = Some(root);

        let dl = u.build_frame(200.0, 200.0);
        let cmd = dl.cmds.iter().find(|c| c.kind == CmdKind::Image).unwrap();
        assert_eq!(&*cmd.src, "first.png");
        assert_eq!(cmd.fit, Fit::Fill);

        u.downcast_mut::<ImageView>(img_id).unwrap().src = Arc::from("second.png");
        u.invalidate_widget(img_id);
        let dl = u.build_frame(200.0, 200.0);
        let cmd = dl.cmds.iter().find(|c| c.kind == CmdKind::Image).unwrap();
        assert_eq!(&*cmd.src, "second.png");
    }
}
