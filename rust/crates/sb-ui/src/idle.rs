//! Port of idle.go: idle-screen gate, target collection, veil show/hide, and retinting.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use caution::{veil, Node};
use sb_core::signal::Timer;
use sb_core::{Hub, Settings, State};

use crate::idle_walker::{preload_walker, start_creature};
use crate::view::View;

pub const IDLE_FADE_IN: Duration = Duration::from_millis(1500);
pub const IDLE_FADE_OUT: Duration = Duration::from_millis(150);
pub const IDLE_SPOTS: usize = 6;

/// Parses simple Go `time.ParseDuration` strings (`"5s"`, `"500ms"`, `"2m"`, `"1m30s"`, etc.).
pub fn parse_go_duration(s: &str) -> Option<Duration> {
    let s = s.trim();
    if s.is_empty() || s.starts_with('-') {
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut total_ns: f64 = 0.0;
    while i < bytes.len() {
        let num_start = i;
        let mut saw_dot = false;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || (bytes[i] == b'.' && !saw_dot)) {
            if bytes[i] == b'.' {
                saw_dot = true;
            }
            i += 1;
        }
        if i == num_start {
            return None;
        }
        let val: f64 = s[num_start..i].parse().ok()?;
        let unit_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_digit() && bytes[i] != b'.' {
            i += 1;
        }
        let mult: f64 = match &s[unit_start..i] {
            "ns" => 1.0,
            "us" | "µs" | "μs" => 1_000.0,
            "ms" => 1_000_000.0,
            "s" => 1_000_000_000.0,
            "m" => 60.0 * 1_000_000_000.0,
            "h" => 3600.0 * 1_000_000_000.0,
            _ => return None,
        };
        total_ns += val * mult;
    }
    if !total_ns.is_finite() || total_ns < 0.0 {
        return None;
    }
    Some(Duration::from_nanos(total_ns as u64))
}

fn idle_test_duration() -> Option<Duration> {
    static D: OnceLock<Option<Duration>> = OnceLock::new();
    *D.get_or_init(|| {
        std::env::var("SWITCHBOARD_IDLE")
            .ok()
            .and_then(|s| parse_go_duration(&s))
            .filter(|d| !d.is_zero())
    })
}

/// Port of Go `idleAfter()`.
pub fn idle_after() -> Duration {
    idle_test_duration().unwrap_or(Duration::from_secs(5 * 60))
}

/// Port of Go `idleGate`.
#[derive(Clone, Debug)]
pub struct IdleGate {
    pub after: Duration,
    pub idle: bool,
    pub blocked: bool,
    pub since: Instant,
}

impl IdleGate {
    pub fn new(after: Duration, blocked: bool, now: Instant) -> Self {
        Self {
            after,
            idle: false,
            blocked,
            since: now,
        }
    }

    pub fn update(&mut self, idle: bool, blocked: bool, now: Instant) {
        if self.blocked && !blocked {
            self.since = now;
        }
        self.idle = idle;
        self.blocked = blocked;
    }

    pub fn wait(&self, now: Instant) -> (Duration, bool) {
        if !self.idle || self.blocked {
            return (Duration::ZERO, false);
        }
        let elapsed = now.saturating_duration_since(self.since);
        (self.after.saturating_sub(elapsed), true)
    }
}

/// Port of Go `idleRect`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct IdleRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Port of Go `idleStage`.
#[derive(Clone, Debug, Default)]
pub struct IdleStage {
    pub w: f64,
    pub h: f64,
    pub floor: f64,
    pub spots: Vec<IdleRect>,
}

/// Port of Go `idleScene`.
pub trait IdleScene {
    fn node(&self) -> Node;
    fn retint(&mut self, set: &Settings);
    fn stop(&mut self);
}

pub struct IdleEffect {
    pub name: &'static str,
    pub start: fn(&View, IdleStage) -> Box<dyn IdleScene>,
}

fn idle_effects() -> &'static [IdleEffect] {
    static EFFECTS: [IdleEffect; 1] = [IdleEffect {
        name: "bean",
        start: |v, st| start_creature(sb_core::idle_bean::bean(), v, st),
    }];
    &EFFECTS
}

pub fn pick_idle_effect() -> &'static IdleEffect {
    let effects = idle_effects();
    if let Ok(want) = std::env::var("SWITCHBOARD_IDLE_EFFECT") {
        if let Some(e) = effects.iter().find(|e| e.name == want) {
            return e;
        }
    }
    let idx = (crate::idle_walker::next_rand_u64() as usize) % effects.len();
    &effects[idx]
}

/// Port of Go `idleFX`, stored in `View.idle` (`ModuleSlot`).
pub struct IdleFx {
    pub gate: IdleGate,
    pub veil: Option<Node>,
    pub scene: Option<Box<dyn IdleScene>>,
    pub timer: Option<Arc<Timer>>,
    pub gen: u64,
    pub asking: bool,
}

impl Default for IdleFx {
    fn default() -> Self {
        Self {
            gate: IdleGate::new(idle_after(), true, Instant::now()),
            veil: None,
            scene: None,
            timer: None,
            gen: 0,
            asking: false,
        }
    }
}

/// Port of Go `(h *Hub) anyBusy() bool`.
pub fn any_busy(h: &Hub) -> bool {
    let mut list = h.agents();
    list.push(h.dispatcher.clone());
    for a in list {
        let st = a.mu.lock().state;
        if matches!(st, State::Working | State::Starting | State::Background) {
            return true;
        }
    }
    false
}

fn reduce_motion(v: &View) -> bool {
    sb_platform::reduce_motion() || v.s.as_ref().is_some_and(|s| s.reduced_motion())
}

impl View {
    fn ensure_idle(&mut self) -> Rc<RefCell<IdleFx>> {
        if let Some(fx) = self.idle.get::<IdleFx>() {
            return fx;
        }
        self.idle.set(IdleFx::default())
    }

    /// Port of Go `(v *View) watchIdle()`.
    pub fn watch_idle(&mut self) {
        let fx = self.ensure_idle();
        fx.borrow_mut().gate = IdleGate::new(idle_after(), true, Instant::now());
        if let Some(s) = self.s.clone() {
            let me = self.weak();
            s.on_idle(idle_after(), move |idle| {
                if let Some(v) = me.upgrade() {
                    let mut v = v.borrow_mut();
                    let fx = v.ensure_idle();
                    fx.borrow_mut().gate.idle = idle;
                    v.sync_idle();
                }
            });
            let me = self.weak();
            s.on_visible(move |_| {
                if let Some(v) = me.upgrade() {
                    v.borrow_mut().sync_idle();
                }
            });
        }
        preload_walker(self);
        self.sync_idle();
    }

    /// Port of Go `(v *View) idleBlocked() bool`.
    pub fn idle_blocked(&self) -> bool {
        self.tour.is_some()
            || self.set.idle_off
            || self.focus.is_some()
            || self.dialog.is_some()
            || self.settings.is_some()
            || !self.s.as_ref().is_some_and(|s| s.visible())
            || any_busy(&self.hub)
    }

    /// Port of Go `(v *View) syncIdle()`.
    pub fn sync_idle(&mut self) {
        if self.s.is_none() {
            return;
        }
        let fx = self.ensure_idle();
        let now = Instant::now();
        let blocked = self.idle_blocked();
        let (should_hide, wait_res, has_veil, gen) = {
            let mut st = fx.borrow_mut();
            let idle = st.gate.idle;
            st.gate.update(idle, blocked, now);
            let should_hide = st.gate.blocked || !st.gate.idle;
            st.gen += 1;
            if let Some(t) = st.timer.take() {
                t.stop();
            }
            let wait_res = st.gate.wait(now);
            (should_hide, wait_res, st.veil.is_some(), st.gen)
        };
        if should_hide {
            self.hide_idle();
        }
        let (d, ok) = wait_res;
        if !ok || has_veil {
            return;
        }
        if d.is_zero() {
            self.show_idle();
            return;
        }
        if let Some(pv) = self.pinned() {
            let t = Timer::after(d, move || {
                pv.update(move |v| {
                    let mut v = v.borrow_mut();
                    let cur_gen = v
                        .idle
                        .get::<IdleFx>()
                        .map(|f| f.borrow().gen)
                        .unwrap_or(0);
                    if gen == cur_gen {
                        v.sync_idle();
                    }
                });
            });
            fx.borrow_mut().timer = Some(t);
        }
    }

    /// Port of Go `(v *View) showIdle()`.
    pub fn show_idle(&mut self) {
        let fx = self.ensure_idle();
        if fx.borrow().asking || reduce_motion(self) {
            return;
        }
        let (Some(body_node), Some(field_node)) = (self.body.clone(), self.field.clone()) else {
            return;
        };
        let nodes = self.idle_targets();
        let total = nodes.len() + 2;

        struct Collect {
            left: usize,
            body: IdleRect,
            field: IdleRect,
            rects: Vec<IdleRect>,
        }
        let col = Rc::new(RefCell::new(Collect {
            left: total,
            body: IdleRect::default(),
            field: IdleRect::default(),
            rects: vec![IdleRect::default(); nodes.len()],
        }));

        fx.borrow_mut().asking = true;
        let me = self.weak();
        let finish = {
            let col = col.clone();
            let me = me.clone();
            Rc::new(move || {
                let done = {
                    let mut c = col.borrow_mut();
                    c.left = c.left.saturating_sub(1);
                    c.left == 0
                };
                if !done {
                    return;
                }
                let Some(v_rc) = me.upgrade() else { return };
                let mut v = v_rc.borrow_mut();
                let fx = v.ensure_idle();
                {
                    let mut st = fx.borrow_mut();
                    st.asking = false;
                    let (d, ok) = st.gate.wait(Instant::now());
                    if !ok || !d.is_zero() || st.veil.is_some() {
                        return;
                    }
                }
                let c = col.borrow();
                let mut stage = IdleStage {
                    w: c.body.w,
                    h: c.body.h,
                    floor: c.field.y + c.field.h - c.body.y,
                    spots: Vec::new(),
                };
                for mut r in c.rects.iter().copied() {
                    r.x -= c.body.x;
                    r.y -= c.body.y;
                    if stage.spots.len() == IDLE_SPOTS
                        || r.w <= 0.0
                        || r.x + r.w < 0.0
                        || r.y + r.h < 0.0
                        || r.x > c.body.w
                        || r.y > c.body.h
                    {
                        continue;
                    }
                    stage.spots.push(r);
                }
                let scene = (pick_idle_effect().start)(&v, stage);
                let scene_node = scene.node();
                let on_dismiss = v.cb(View::hide_idle);
                let vl = veil()
                    .fade_in(IDLE_FADE_IN)
                    .clips()
                    .on_dismiss(on_dismiss)
                    .kids([scene_node]);
                if let Some(body) = &v.body {
                    body.add(vl.clone());
                }
                let mut st = fx.borrow_mut();
                st.scene = Some(scene);
                st.veil = Some(vl);
            })
        };

        {
            let col = col.clone();
            let finish = finish.clone();
            body_node.bounds(move |x, y, w, h| {
                col.borrow_mut().body = IdleRect { x, y, w, h };
                finish();
            });
        }
        {
            let col = col.clone();
            let finish = finish.clone();
            field_node.bounds(move |x, y, w, h| {
                col.borrow_mut().field = IdleRect { x, y, w, h };
                finish();
            });
        }
        for (i, n) in nodes.into_iter().enumerate() {
            let col = col.clone();
            let finish = finish.clone();
            n.bounds(move |x, y, w, h| {
                col.borrow_mut().rects[i] = IdleRect { x, y, w, h };
                finish();
            });
        }
    }

    /// Port of Go `(v *View) idleTargets() []*caution.Node`.
    pub fn idle_targets(&self) -> Vec<Node> {
        let mut lists: Vec<Vec<Node>> = Vec::new();
        for s in &self.sections {
            if s.shown {
                lists.push(s.body.children());
            }
        }
        let mut out = Vec::new();
        let mut i = 0usize;
        while out.len() < 2 * IDLE_SPOTS {
            let mut added = false;
            for l in &lists {
                if i < l.len() {
                    out.push(l[i].clone());
                    added = true;
                }
            }
            if !added {
                break;
            }
            i += 1;
        }
        out
    }

    /// Port of Go `(v *View) hideIdle()`.
    pub fn hide_idle(&mut self) {
        let Some(fx) = self.idle.get::<IdleFx>() else {
            return;
        };
        let veil_node = {
            let mut st = fx.borrow_mut();
            let Some(vl) = st.veil.take() else {
                return;
            };
            if let Some(mut sc) = st.scene.take() {
                sc.stop();
            }
            vl
        };
        veil_node.fade_out(IDLE_FADE_OUT);
        if let Some(later) = self.later() {
            later(2 * IDLE_FADE_OUT, Box::new(move || veil_node.remove()));
        } else {
            veil_node.remove();
        }
    }

    /// Port of Go `(v *View) retintIdle()`.
    pub fn retint_idle(&mut self) {
        preload_walker(self);
        if let Some(fx) = self.idle.get::<IdleFx>() {
            if let Some(sc) = fx.borrow_mut().scene.as_mut() {
                sc.retint(&self.set);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caution::{panel, vstack};
    use crate::view::{Section, WallSlot};

    #[test]
    fn idle_gate_waits_after_unblocking() {
        let t0 = Instant::now();
        let mut g = IdleGate::new(Duration::from_secs(300), true, t0);
        // Idle while blocked -> does not start.
        g.update(true, true, t0 + Duration::from_secs(10));
        assert_eq!(g.wait(t0 + Duration::from_secs(10)), (Duration::ZERO, false));

        // Unblock while idle -> counts full `after` from unblock instant.
        let t1 = t0 + Duration::from_secs(20);
        g.update(true, false, t1);
        assert_eq!(g.wait(t1), (Duration::from_secs(300), true));
        assert_eq!(
            g.wait(t1 + Duration::from_secs(120)),
            (Duration::from_secs(180), true)
        );
        assert_eq!(
            g.wait(t1 + Duration::from_secs(350)),
            (Duration::ZERO, true)
        );

        // No longer idle -> stopped.
        g.update(false, false, t1 + Duration::from_secs(360));
        assert_eq!(
            g.wait(t1 + Duration::from_secs(360)),
            (Duration::ZERO, false)
        );
    }

    #[test]
    fn parse_go_duration_handles_units() {
        assert_eq!(parse_go_duration("5s"), Some(Duration::from_secs(5)));
        assert_eq!(parse_go_duration("250ms"), Some(Duration::from_millis(250)));
        assert_eq!(parse_go_duration("2m30s"), Some(Duration::from_secs(150)));
        assert_eq!(parse_go_duration(""), None);
        assert_eq!(parse_go_duration("-5s"), None);
    }

    #[test]
    fn idle_targets_interleaves_shown_sections_up_to_limit() {
        let dir = tempfile::tempdir().unwrap();
        let hub = Hub::new(Default::default(), dir.path().join("s.json").to_str().unwrap());
        let vref = View::new(None, hub, false);
        let mut v = vref.borrow_mut();

        let make_sec = |shown: bool, n: usize| {
            let body = vstack();
            for _ in 0..n {
                body.add(panel());
            }
            Section {
                key: "k".into(),
                title: "t".into(),
                head: panel(),
                body,
                count: panel(),
                node: panel(),
                more: None,
                more_text: None,
                slot: WallSlot::new(),
                inbox: false,
                shown,
            }
        };
        v.sections.push(make_sec(true, 10));
        v.sections.push(make_sec(false, 5));
        v.sections.push(make_sec(true, 10));

        let targets = v.idle_targets();
        assert_eq!(targets.len(), 2 * IDLE_SPOTS);
        // Alternating between section 0 and section 2.
        assert_eq!(targets[0], v.sections[0].body.children()[0]);
        assert_eq!(targets[1], v.sections[2].body.children()[0]);
        assert_eq!(targets[2], v.sections[0].body.children()[1]);
    }
}
