//! Frame-loop pacing, dropped-present backoff (`Presenter`), and the `GpuFrameLoop<D>` bridge
//! connecting `caution_ui::Ui` display-list building to `caution_gpu::Renderer<D>`.

use caution_gfx::{Color, DisplayList};
use caution_gpu::{Device, Frame as GpuFrame, FrameResult, Renderer};
use caution_ui::{theme, Ui, T};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub const PACER_FLOOR: Duration = Duration::from_nanos(1_000_000_000 / 60);
pub const FRAME_SLACK: Duration = Duration::from_millis(2);
pub const FIRST_RETRY: Duration = Duration::from_millis(50);
pub const MAX_RETRY: Duration = Duration::from_secs(2);

#[derive(Default, Clone, Copy, Debug)]
pub struct LoopWait {
    pub animating: bool,
    pub hidden: bool,
    pub min_frame: Duration,
    pub since_draw: Duration,
    pub tick: Option<Duration>,
    pub retry: Option<Duration>,
}

pub fn next_step(w: LoopWait) -> Option<Duration> {
    if w.animating {
        return Some(w.min_frame.saturating_sub(w.since_draw));
    }
    if w.hidden {
        return None;
    }
    match (w.tick.filter(|d| !d.is_zero()), w.retry) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

pub fn pacer_delay(w: LoopWait) -> Option<Duration> {
    next_step(w).map(|d| d.max(PACER_FLOOR))
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawResult {
    pub painted: bool,
    pub empty: bool,
    pub oversized: bool,
    pub stopped: bool,
    pub animating: bool,
}

impl DrawResult {
    pub fn from_gpu(res: FrameResult, wants_animation: bool) -> Self {
        Self {
            painted: res.painted,
            empty: res.empty,
            oversized: res.oversized,
            stopped: res.stopped,
            animating: wants_animation && !res.empty && !res.oversized && !res.stopped,
        }
    }
}

#[derive(Default, Debug)]
pub struct Presenter {
    pub unshown: bool,
    pub wait: Duration,
    retry_at: Option<Instant>,
}

impl Presenter {
    pub fn frame(&mut self, res: DrawResult, now: Instant, present: impl FnOnce() -> bool) {
        if res.empty || res.oversized || res.stopped {
            self.shown();
        } else if res.painted || self.unshown {
            self.present(now, present);
        }
    }

    pub fn present(&mut self, now: Instant, present: impl FnOnce() -> bool) {
        crate::stats::PRESENTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if present() {
            self.shown();
            return;
        }
        self.unshown = true;
        self.wait = (self.wait * 2).clamp(FIRST_RETRY, MAX_RETRY);
        self.retry_at = Some(now + self.wait);
    }

    fn shown(&mut self) {
        self.unshown = false;
        self.wait = Duration::ZERO;
        self.retry_at = None;
    }

    pub fn retry_in(&self, now: Instant) -> Option<Duration> {
        self.retry_at.map(|at| at.saturating_duration_since(now))
    }
}

/// Triple-buffered `Arc<DisplayList>` pool matching Go's `lists [3]gfx.DisplayList`:
/// the renderer retains the last shown list (`Arc::strong_count == 2`), so cycling three slots
/// always finds a unique slot (`Arc::get_mut`) without per-frame heap allocation.
pub struct DisplayListPool {
    slots: [Arc<DisplayList>; 3],
}

impl Default for DisplayListPool {
    fn default() -> Self {
        Self::new()
    }
}

impl DisplayListPool {
    pub fn new() -> Self {
        Self {
            slots: [
                Arc::new(DisplayList::default()),
                Arc::new(DisplayList::default()),
                Arc::new(DisplayList::default()),
            ],
        }
    }

    /// Copies `src` into a free slot (reusing its `Vec` capacity) and returns a shared handle.
    pub fn copy_from(&mut self, src: &DisplayList) -> Arc<DisplayList> {
        for slot in &mut self.slots {
            if let Some(dst) = Arc::get_mut(slot) {
                dst.cmds.clear();
                dst.cmds.extend(src.cmds.iter().cloned());
                dst.geom_animation = src.geom_animation;
                return slot.clone();
            }
        }
        let mut fallback = DisplayList::default();
        fallback.cmds.extend(src.cmds.iter().cloned());
        fallback.geom_animation = src.geom_animation;
        Arc::new(fallback)
    }
}

/// Retained `Renderer<D>` + `Presenter` + triple-buffered display list bridge (port of Go's
/// `frameLoop` render/present core in `terminal/frameloop.go`).
pub struct GpuFrameLoop<D: Device> {
    pub renderer: Renderer<D>,
    pub presenter: Presenter,
    pub pool: DisplayListPool,
    pub animating: bool,
    pub last_draw: Instant,
}

impl<D: Device> GpuFrameLoop<D> {
    pub fn new(renderer: Renderer<D>) -> Self {
        Self {
            renderer,
            presenter: Presenter::default(),
            pool: DisplayListPool::new(),
            animating: false,
            last_draw: Instant::now(),
        }
    }

    /// Uploads finished background image decodes and invalidates `ui` if any arrived.
    pub fn upload_images(&mut self, ui: &mut Ui) -> bool {
        if self.renderer.upload_images() {
            ui.invalidate_all();
            true
        } else {
            false
        }
    }

    /// Renders `dl` through `Renderer<D>` without presenting (for [`crate::Transport::draw`],
    /// where `Client` drives [`Presenter`] directly).
    pub fn render_list(
        &mut self,
        dl: &Arc<DisplayList>,
        bg: Color,
        frame: crate::Frame,
    ) -> DrawResult {
        let gpu_frame = GpuFrame {
            view_w: frame.view_w,
            view_h: frame.view_h,
            dev_w: frame.dev_w as i32,
            dev_h: frame.dev_h as i32,
            target: None,
            time: frame.time,
            skip_unpainted: frame.skip_unpainted,
        };
        let res = self.renderer.render(dl, bg, &gpu_frame);
        let draw = DrawResult::from_gpu(res, dl.wants_animation());
        self.animating = draw.animating;
        self.last_draw = Instant::now();
        draw
    }

    /// Builds a frame from `ui` and renders it through `Renderer<D>` (caller presents via
    /// [`Self::present`] or [`Self::draw_and_present_ui`]).
    pub fn render_ui(&mut self, ui: &mut Ui, frame: crate::Frame) -> DrawResult {
        ui.note_dpr(frame.dpr);
        let built = ui.build_frame(frame.view_w, frame.view_h);
        let dl = self.pool.copy_from(built);
        let bg = theme::color(T::Bg);
        self.render_list(&dl, bg, frame)
    }

    /// Full render + `Presenter::frame` step (matches Go `frameLoop.fullDraw`).
    pub fn draw_and_present(
        &mut self,
        dl: &Arc<DisplayList>,
        bg: Color,
        mut frame: crate::Frame,
    ) -> DrawResult {
        frame.skip_unpainted = !self.presenter.unshown;
        let res = self.render_list(dl, bg, frame);
        let now = Instant::now();
        self.presenter
            .frame(res, now, || self.renderer.present());
        self.last_draw = Instant::now();
        res
    }

    /// Full UI build + render + `Presenter::frame` step.
    pub fn draw_and_present_ui(&mut self, ui: &mut Ui, mut frame: crate::Frame) -> DrawResult {
        frame.skip_unpainted = !self.presenter.unshown;
        let res = self.render_ui(ui, frame);
        let now = Instant::now();
        self.presenter
            .frame(res, now, || self.renderer.present());
        self.last_draw = Instant::now();
        res
    }

    /// Attempts partial animation redraw without presenting (for [`crate::Transport::partial_draw`]).
    pub fn render_partial(&mut self, frame: crate::Frame) -> bool {
        let gpu_frame = GpuFrame {
            view_w: frame.view_w,
            view_h: frame.view_h,
            dev_w: frame.dev_w as i32,
            dev_h: frame.dev_h as i32,
            target: None,
            time: frame.time,
            skip_unpainted: false,
        };
        let bg = theme::color(T::Bg);
        let ok = self.renderer.render_partial(bg, &gpu_frame);
        if ok {
            self.last_draw = Instant::now();
        }
        ok
    }

    /// Partial animation redraw + present (matches Go `frameLoop.partialDraw`).
    pub fn partial_draw_and_present(&mut self, frame: crate::Frame) -> bool {
        if !self.render_partial(frame) {
            return false;
        }
        self.presenter
            .present(Instant::now(), || self.renderer.present());
        self.last_draw = Instant::now();
        true
    }

    pub fn present(&mut self) -> bool {
        self.renderer.present()
    }

    pub fn animation_every(&self) -> Duration {
        self.renderer.animation_every()
    }

    pub fn animation_is_invisible(&self) -> bool {
        self.renderer.animation_is_invisible()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use caution_gfx::{hex, r, Corners, WHITE};
    use caution_gpu::gputest;

    #[test]
    fn pacer_cases() {
        let ms = Duration::from_millis;
        let cases = [
            (LoopWait::default(), None),
            (
                LoopWait {
                    animating: true,
                    ..Default::default()
                },
                Some(PACER_FLOOR),
            ),
            (
                LoopWait {
                    animating: true,
                    min_frame: ms(50),
                    since_draw: ms(10),
                    ..Default::default()
                },
                Some(ms(40)),
            ),
            (
                LoopWait {
                    tick: Some(ms(1000)),
                    ..Default::default()
                },
                Some(ms(1000)),
            ),
            (
                LoopWait {
                    retry: Some(ms(200)),
                    ..Default::default()
                },
                Some(ms(200)),
            ),
            (
                LoopWait {
                    tick: Some(ms(1000)),
                    retry: Some(ms(100)),
                    ..Default::default()
                },
                Some(ms(100)),
            ),
            (
                LoopWait {
                    retry: Some(ms(0)),
                    ..Default::default()
                },
                Some(PACER_FLOOR),
            ),
            (
                LoopWait {
                    hidden: true,
                    tick: Some(ms(1000)),
                    ..Default::default()
                },
                None,
            ),
            (
                LoopWait {
                    hidden: true,
                    retry: Some(ms(1000)),
                    ..Default::default()
                },
                None,
            ),
        ];
        for (w, want) in cases {
            assert_eq!(pacer_delay(w), want);
        }
    }

    #[test]
    fn dropped_present() {
        let mut p = Presenter::default();
        let now = Instant::now();
        let mut n = 0;
        p.frame(
            DrawResult {
                painted: true,
                ..Default::default()
            },
            now,
            || {
                n += 1;
                false
            },
        );
        assert!(p.unshown);
        p.frame(DrawResult::default(), now, || {
            n += 1;
            true
        });
        assert!(!p.unshown);
        p.frame(DrawResult::default(), now, || {
            n += 1;
            true
        });
        assert_eq!(n, 2);
    }

    #[test]
    fn stopped_present() {
        let mut p = Presenter {
            unshown: true,
            ..Default::default()
        };
        p.frame(
            DrawResult {
                stopped: true,
                ..Default::default()
            },
            Instant::now(),
            || panic!(),
        );
        assert!(!p.unshown);
    }

    #[test]
    fn backoff() {
        let mut p = Presenter::default();
        let now = Instant::now();
        for ms in [50, 100, 200, 400, 800, 1600, 2000, 2000] {
            p.present(now, || false);
            assert_eq!(p.wait, Duration::from_millis(ms));
        }
        assert_eq!(p.retry_in(now), Some(MAX_RETRY));
        assert_eq!(p.retry_in(now + MAX_RETRY), Some(Duration::ZERO));
        p.present(now, || true);
        assert_eq!(p.retry_in(now), None);
        assert_eq!(p.wait, Duration::ZERO);
    }

    /// Exact port of Go `present_test.go:TestDroppedPresent` against the real retained `Renderer`.
    #[test]
    fn dropped_present_real_renderer() {
        let dev = gputest::Device::new();
        let renderer = Renderer::new(dev).map_err(|(e, _)| e).unwrap();
        let mut fl = GpuFrameLoop::new(renderer);
        let mut dl = DisplayList::default();
        dl.fill(r(10.0, 10.0, 40.0, 20.0), WHITE, Corners::default());
        let dl = Arc::new(dl);
        let frame = crate::Frame {
            view_w: 100.0,
            view_h: 80.0,
            dev_w: 200,
            dev_h: 160,
            dpr: 2.0,
            time: 0.0,
            skip_unpainted: true,
        };

        let draw = |fl: &mut GpuFrameLoop<gputest::Device>| -> u64 {
            let before = crate::stats::stats().presented;
            fl.draw_and_present(&dl, hex("#000000"), frame);
            crate::stats::stats().presented - before
        };

        fl.renderer.device_mut().drop_presents = true;
        assert_eq!(draw(&mut fl), 1);
        assert!(fl.presenter.unshown);

        // Unchanged frame after a dropped present MUST still present once (skip_unpainted=false).
        fl.renderer.device_mut().drop_presents = false;
        assert_eq!(draw(&mut fl), 1);
        assert!(!fl.presenter.unshown);

        // Unchanged frame after a shown frame must NOT present again.
        assert_eq!(draw(&mut fl), 0);
    }

    #[test]
    fn display_list_pool_reuses_slots() {
        let mut pool = DisplayListPool::new();
        let mut src = DisplayList::default();
        src.fill(r(0.0, 0.0, 10.0, 10.0), WHITE, Corners::default());
        let a = pool.copy_from(&src);
        let b = pool.copy_from(&src);
        assert!(!Arc::ptr_eq(&a, &b));
        let c = pool.copy_from(&src);
        assert!(!Arc::ptr_eq(&a, &c) && !Arc::ptr_eq(&b, &c));
        drop(a);
        // Dropping `a` frees slot 0 so the next copy reuses an existing slot without allocating.
        let d = pool.copy_from(&src);
        assert!(Arc::strong_count(&d) == 2);
    }
}
