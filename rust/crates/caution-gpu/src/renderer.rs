//! Port of render/renderer.go: turns a `gfx::DisplayList` into instanced SDF draws, layers and
//! user shader quads, repainting only damaged rects of a retained scene texture.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;

use caution_gfx::{self as gfx, Cmd, CmdKind, Color, Corners, DamagePlan, DisplayList, Rect};
use caution_text::{Atlas, NeedsReset, Registry, Shaper, ATLAS_SIZE, PHASES};
use smallvec::SmallVec;

use crate::device::{Device, Error, Filter, Pipeline, PipelineSpec};
use crate::images::{fit_image, ImageStore, ImgState};
use crate::shaders::{INSTANCE_FLOATS, MODE_RECT, MODE_SHADOW, MODE_SOLID, MODE_TEXTURED, PASSTHROUGH_FRAG};

/// Fast non-cryptographic hasher (FxHash) for internal lookup tables with zero extra deps.
#[derive(Default)]
struct FxHasher(u64);

const FX_K: u64 = 0x517cc1b727220a95;

impl FxHasher {
    #[inline]
    fn mix(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(FX_K);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        while bytes.len() >= 8 {
            self.mix(u64::from_ne_bytes(bytes[..8].try_into().unwrap()));
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            self.mix(u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as u64);
            bytes = &bytes[4..];
        }
        if bytes.len() >= 2 {
            self.mix(u16::from_ne_bytes(bytes[..2].try_into().unwrap()) as u64);
            bytes = &bytes[2..];
        }
        if let Some(&b) = bytes.first() {
            self.mix(b as u64);
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.mix(i as u64);
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.mix(i as u64);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.mix(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.mix(i as u64);
    }

    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.mix(i as u32 as u64);
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;

const GLYPH_CACHE_BITS: u32 = 11;
const GLYPH_CACHE_SIZE: usize = 1 << GLYPH_CACHE_BITS;
const GLYPH_CACHE_MASK: usize = GLYPH_CACHE_SIZE - 1;
const INV_ATLAS_SIZE: f32 = 1.0 / ATLAS_SIZE as f32;

#[derive(Clone, Copy, Default)]
struct CachedGlyph {
    uv: [f32; 4],
    bx: f32,
    by: f32,
    w: f32,
    h: f32,
    colored: bool,
}

#[derive(Clone, Copy, Default)]
struct GlyphCacheEntry {
    face: u32,
    size: u32,
    dpr: i32,
    gid: u16,
    phase: u8,
    state: u8, // 0 = empty, 1 = inkless (None), 2 = cached glyph (Some)
    glyph: CachedGlyph,
}

#[inline]
fn glyph_cache_slot(face: u32, size: u32, dpr: i32, gid: u16, phase: u8) -> usize {
    let k = ((face as u64) << 40)
        ^ ((size as u64) << 18)
        ^ ((dpr as u32 as u64) << 10)
        ^ ((gid as u64) << 2)
        ^ (phase as u64);
    ((k.wrapping_mul(FX_K)) >> (64 - GLYPH_CACHE_BITS)) as usize & GLYPH_CACHE_MASK
}

const IMG_PLACEHOLDER: Color = gfx::rgba(0.5, 0.55, 0.6, 0.08);
const IMG_ERROR_TINT: Color = gfx::rgba(0.9, 0.3, 0.3, 0.12);

pub const LAYER_IDLE_FRAMES: u64 = 60;
pub const MAX_POOL_BYTES: usize = 64 << 20;
pub const MAX_USER_PROGS: usize = 48;

/// What a target draws through; the part of Go's `target` that `flushBatch` needs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct View {
    origin_x: f32,
    origin_y: f32,
    view_w: f32,
    view_h: f32,
    flip_y: f32,
}

struct PooledLayer<T> {
    tex: T,
    key: (i32, i32),
    bytes: usize,
    released: u64,
}

struct Target<T> {
    tex: T,
    view: View,
    dev_w: i32,
    dev_h: i32,
    pooled: Option<PooledLayer<T>>,
}

impl<T: Clone> Target<T> {
    fn layer_tex(&self) -> &T {
        &self.tex
    }
}

struct UserProgram<P> {
    pipe: Option<P>,
    used: u64,
    frag: Arc<str>,
    names: SmallVec<[Arc<str>; 4]>,
    with_content: bool,
}

/// Go `render.Frame`.
#[derive(Clone, Debug)]
pub struct Frame<T> {
    pub view_w: f32,
    pub view_h: f32,
    pub dev_w: i32,
    pub dev_h: i32,
    /// `None` draws to the window.
    pub target: Option<T>,
    pub time: f32,
    pub skip_unpainted: bool,
}

impl<T> Default for Frame<T> {
    fn default() -> Self {
        Frame { view_w: 0.0, view_h: 0.0, dev_w: 0, dev_h: 0, target: None, time: 0.0, skip_unpainted: false }
    }
}

/// Go `render.FrameResult`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameResult {
    pub painted: bool,
    pub rects: usize,
    pub full: bool,
    pub oversized: bool,
    pub stopped: bool,
    pub empty: bool,
}

/// Go `render.FrameCounts`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameCounts {
    pub full: u64,
    pub damage: u64,
    pub partial: u64,
}

/// Per-frame work counters (reset at the start of each `render`/`render_partial`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameStats {
    pub draw_calls: u32,
    pub instances: u32,
    pub damage_rects: u32,
    pub layers: u32,
    pub shader_quads: u32,
}

struct SceneFbo<T> {
    tex: T,
    dev_w: i32,
    dev_h: i32,
    view_w: f32,
    view_h: f32,
}

pub struct Renderer<D: Device> {
    pub fonts: Registry,
    pub shaper: Shaper,
    pub atlas: Atlas,
    pub images: ImageStore<D::Texture>,
    pub frames: FrameCounts,
    pub stats: FrameStats,

    dev: D,
    prog: D::Pipeline,
    tex: D::Texture,
    cur: View,
    oversized: bool,
    failed: bool,

    data: Vec<f32>,
    count: usize,
    last_dpr: f32,
    time: f32,
    layer_pool: FastMap<(i32, i32), Vec<PooledLayer<D::Texture>>>,
    pool_bytes: usize,
    frame_no: u64,
    user_progs: FastMap<u64, UserProgram<D::Pipeline>>,
    prog_tick: u64,
    last_view_w: f32,
    last_view_h: f32,
    last_uber_view: Option<View>,

    scene: Option<SceneFbo<D::Texture>>,
    retained: Option<Arc<DisplayList>>,
    plan: DamagePlan,
    layer_cache: FastMap<usize, Target<D::Texture>>,
    scene_scissor: Option<[i32; 4]>,
    last_bg: Option<Color>,
    last_target: Option<Option<D::Texture>>,

    targets: Vec<Target<D::Texture>>,
    trim_scratch: Vec<(u64, (i32, i32), usize)>,
    glyph_cache: Box<[GlyphCacheEntry; GLYPH_CACHE_SIZE]>,
    glyph_cache_gen: u64,
    glyph_cache_atlas_len: usize,
}

fn dev_err(e: Error) -> Error {
    e
}

impl<D: Device> Renderer<D> {
    /// Go `render.New`, with a fresh font registry.
    pub fn new(dev: D) -> Result<Self, (Error, D)> {
        Self::with_fonts(dev, Registry::new())
    }

    /// Like [`Self::new`] sharing `fonts` with the UI's measurer.
    pub fn with_fonts(mut dev: D, fonts: Registry) -> Result<Self, (Error, D)> {
        let prog = match dev.new_pipeline(PipelineSpec::Uber) {
            Ok(p) => p,
            Err(e) => return Err((dev_err(e), dev)),
        };
        let tex = match dev.new_texture(ATLAS_SIZE as i32, ATLAS_SIZE as i32, Filter::Linear) {
            Ok(t) => t,
            Err(e) => {
                dev.delete_pipeline(prog);
                return Err((e, dev));
            }
        };
        let glyph_cache_gen = fonts.gen();
        Ok(Renderer {
            shaper: Shaper::new(fonts.clone()),
            atlas: Atlas::new(fonts.clone()),
            fonts,
            images: ImageStore::new(),
            frames: FrameCounts::default(),
            stats: FrameStats::default(),
            dev,
            prog,
            tex,
            cur: View::default(),
            oversized: false,
            failed: false,
            data: vec![0.0; 4096 * INSTANCE_FLOATS],
            count: 0,
            last_dpr: 0.0,
            time: 0.0,
            layer_pool: FastMap::default(),
            pool_bytes: 0,
            frame_no: 0,
            user_progs: FastMap::default(),
            prog_tick: 0,
            last_view_w: 0.0,
            last_view_h: 0.0,
            last_uber_view: None,
            scene: None,
            retained: None,
            plan: DamagePlan::default(),
            layer_cache: FastMap::default(),
            scene_scissor: None,
            last_bg: None,
            last_target: None,
            targets: Vec::new(),
            trim_scratch: Vec::new(),
            glyph_cache: Box::new([GlyphCacheEntry::default(); GLYPH_CACHE_SIZE]),
            glyph_cache_gen,
            glyph_cache_atlas_len: 0,
        })
    }

    pub fn device(&self) -> &D {
        &self.dev
    }

    pub fn device_mut(&mut self) -> &mut D {
        &mut self.dev
    }

    /// Present the frame drawn to the window (Go callers call `dev.Present()` themselves).
    pub fn present(&mut self) -> bool {
        self.dev.present()
    }

    pub fn lost(&self) -> bool {
        self.dev.lost()
    }

    /// The display list the scene currently shows.
    pub fn retained(&self) -> Option<&Arc<DisplayList>> {
        self.retained.as_ref()
    }

    pub fn preload_image(&mut self, src: &str) {
        self.images.preload(src);
    }

    pub fn image_ready(&mut self, src: &str) -> bool {
        self.images.ready(src)
    }

    /// Uploads finished image decodes (Go `Images.Upload`); render thread only.
    pub fn upload_images(&mut self) -> bool {
        self.images.upload(&mut self.dev)
    }

    pub fn restore(&mut self) -> bool {
        if !self.dev.restore() {
            return false;
        }
        // every gpu object died with the old context, so nothing is deleted
        let prog = match self.dev.new_pipeline(PipelineSpec::Uber) {
            Ok(p) => p,
            Err(e) => {
                self.fail(&e);
                return true;
            }
        };
        let tex = match self.dev.new_texture(ATLAS_SIZE as i32, ATLAS_SIZE as i32, Filter::Linear) {
            Ok(t) => t,
            Err(e) => {
                self.fail(&e);
                return true;
            }
        };
        self.prog = prog;
        self.tex = tex;
        self.failed = false;
        self.count = 0;
        self.last_uber_view = None;
        self.atlas.reset();
        self.clear_glyph_cache();
        self.images.evict();
        self.layer_cache.clear();
        self.layer_pool.clear();
        self.pool_bytes = 0;
        self.user_progs.clear();
        self.scene = None;
        self.retained = None;
        self.plan = DamagePlan::default();
        self.last_bg = None;
        self.last_target = None;
        true
    }

    fn fail(&mut self, e: &Error) {
        if !self.failed {
            log::error!("caution: {e}, drawing stopped");
        }
        self.failed = true;
    }

    /// Go `Render`. The list is retained (for damage diffs and `render_partial`) until the next
    /// call, so keep the `Arc` cheap to share rather than cloning lists.
    pub fn render(&mut self, dl: &Arc<DisplayList>, background: Color, fr: &Frame<D::Texture>) -> FrameResult {
        self.stats = FrameStats::default();
        let mut res = self.render_inner(dl, background, fr);
        res.stopped = res.stopped || self.failed;
        res
    }

    fn render_inner(&mut self, dl: &Arc<DisplayList>, background: Color, fr: &Frame<D::Texture>) -> FrameResult {
        if self.dev.lost() || self.failed {
            self.images.discard_uploads();
            return FrameResult { stopped: true, ..Default::default() };
        }
        if fr.dev_w <= 0 || fr.dev_h <= 0 || fr.view_w <= 0.0 || fr.view_h <= 0.0 {
            return FrameResult { empty: true, ..Default::default() };
        }
        if !self.fits(fr) {
            return FrameResult { oversized: true, ..Default::default() };
        }
        self.time = fr.time;
        let images_changed = self.images.drain_uploads(&mut self.dev);
        self.images.sweep(&mut self.dev, dl.cmds.iter().filter(|c| c.kind == CmdKind::Image).map(|c| &*c.src));
        let dpr = fr.dev_w as f32 / fr.view_w;
        let dpr_changed = dpr != self.last_dpr;
        if dpr_changed {
            if self.last_dpr != 0.0 {
                self.atlas.reset();
                self.clear_glyph_cache();
                self.flush_layer_cache();
                self.clear_layer_pool();
            }
            self.last_dpr = dpr;
        }
        let view_changed = fr.view_w != self.last_view_w || fr.view_h != self.last_view_h;
        if view_changed {
            if self.last_view_w != 0.0 {
                self.flush_layer_cache();
                self.clear_layer_pool();
            }
            self.last_view_w = fr.view_w;
            self.last_view_h = fr.view_h;
        }
        let view = Rect::new(0.0, 0.0, fr.view_w, fr.view_h);
        let same_dl = !view_changed && self.retained.as_ref().is_some_and(|prev| Arc::ptr_eq(prev, dl));
        let can_damage = !dpr_changed && !images_changed && self.scene_matches(fr) && self.last_bg == Some(background);

        if same_dl && can_damage {
            self.flush_layer_cache();
            self.trim_layer_pool();
            self.scene_scissor = None;
            self.count = 0;
            if self.plan.rects.is_empty() {
                self.frames.damage += 1;
                if fr.skip_unpainted && self.last_target.as_ref() == Some(&fr.target) {
                    return FrameResult::default();
                }
                self.blit(fr);
                return FrameResult { painted: false, rects: 0, ..Default::default() };
            }
            let area: f32 = self.plan.rects.iter().map(|r| r.w * r.h).sum();
            if area <= 0.6 * view.w * view.h {
                self.sync_glyph_cache();
                self.frames.damage += 1;
                let rects = std::mem::take(&mut self.plan.rects);
                for d in &rects {
                    self.partial_pass(&dl.cmds, *d, background, dpr);
                }
                let n = rects.len();
                self.plan.rects = rects;
                self.scene_scissor = None;
                self.blit(fr);
                self.stats.damage_rects = n as u32;
                return FrameResult { painted: true, rects: n, ..Default::default() };
            }
            // animated area > 60% of view: fall through to full repaint (plan & retained already valid)
            self.sync_glyph_cache();
            self.frames.full += 1;
            let scene = self.scene_target();
            self.bind_target(&scene.tex, scene.view, scene.dev_w, scene.dev_h);
            self.dev.clear(background.r, background.g, background.b, 1.0);
            let mut targets = std::mem::take(&mut self.targets);
            targets.clear();
            targets.push(scene);
            self.exec_range(&dl.cmds, 0, dl.cmds.len(), &mut targets, dpr);
            let top = targets.last().map(|t| t.view).unwrap_or_default();
            self.flush_batch(top, None);
            targets.clear();
            self.targets = targets;
            self.blit(fr);
            return FrameResult { painted: true, full: true, ..Default::default() };
        }

        let mut damage = None;
        if !same_dl {
            let plan = gfx::plan_damage(dl, view);
            if can_damage {
                damage = gfx::diff_damage(self.retained.as_deref(), Some(dl), view, &plan.rects);
            }
            self.flush_layer_cache();
            self.trim_layer_pool();
            if !self.ensure_scene(fr) {
                return FrameResult { stopped: true, ..Default::default() };
            }
            self.retained = Some(dl.clone());
            self.plan = plan;
        } else {
            self.flush_layer_cache();
            self.trim_layer_pool();
            if !self.ensure_scene(fr) {
                return FrameResult { stopped: true, ..Default::default() };
            }
        }
        self.last_bg = Some(background);
        self.scene_scissor = None;
        self.count = 0;

        if let Some(damage) = damage {
            self.frames.damage += 1;
            if damage.is_empty() && fr.skip_unpainted && self.last_target.as_ref() == Some(&fr.target) {
                return FrameResult::default();
            }
            if !damage.is_empty() {
                self.sync_glyph_cache();
                for d in &damage {
                    self.partial_pass(&dl.cmds, *d, background, dpr);
                }
            }
            self.scene_scissor = None;
            self.blit(fr);
            self.stats.damage_rects = damage.len() as u32;
            return FrameResult { painted: !damage.is_empty(), rects: damage.len(), ..Default::default() };
        }

        self.sync_glyph_cache();
        self.frames.full += 1;
        let scene = self.scene_target();
        self.bind_target(&scene.tex, scene.view, scene.dev_w, scene.dev_h);
        self.dev.clear(background.r, background.g, background.b, 1.0);
        let mut targets = std::mem::take(&mut self.targets);
        targets.clear();
        targets.push(scene);
        self.exec_range(&dl.cmds, 0, dl.cmds.len(), &mut targets, dpr);
        let top = targets.last().map(|t| t.view).unwrap_or_default();
        self.flush_batch(top, None);
        targets.clear();
        self.targets = targets;
        self.blit(fr);
        FrameResult { painted: true, full: true, ..Default::default() }
    }

    fn fits(&mut self, fr: &Frame<D::Texture>) -> bool {
        let max = self.dev.max_texture_size();
        if fr.dev_w <= max && fr.dev_h <= max {
            self.oversized = false;
            return true;
        }
        if !self.oversized {
            log::warn!("caution: {}x{} frame is past the GPU's {max} px texture limit, not drawing", fr.dev_w, fr.dev_h);
        }
        self.oversized = true;
        false
    }

    fn scene_matches(&self, fr: &Frame<D::Texture>) -> bool {
        self.scene
            .as_ref()
            .is_some_and(|s| s.dev_w == fr.dev_w && s.dev_h == fr.dev_h && s.view_w == fr.view_w && s.view_h == fr.view_h)
    }

    fn exec_range(&mut self, cmds: &[Cmd], start: usize, end: usize, targets: &mut Vec<Target<D::Texture>>, dpr: f32) {
        let mut begin_idxs: SmallVec<[usize; 8]> = SmallVec::new();
        let mut cur_view = targets.last().unwrap().view;
        let mut i = start;
        while i < end {
            let cmd = &cmds[i];
            match cmd.kind {
                CmdKind::LayerBegin => {
                    if let Some(span) = self.plan.layers.get(&i).copied() {
                        if span.cacheable && self.layer_cache.contains_key(&i) {
                            self.composite_cached(&cmds[span.end], i, cur_view);
                            i = span.end + 1;
                            continue;
                        }
                    }
                    self.flush_batch(cur_view, None);
                    match self.acquire_layer(cmd.rect, dpr) {
                        Some(t) => {
                            cur_view = t.view;
                            self.bind_target(&t.tex, t.view, t.dev_w, t.dev_h);
                            targets.push(t);
                            begin_idxs.push(i);
                            self.dev.clear(0.0, 0.0, 0.0, 0.0);
                        }
                        None => {
                            if let Some(span) = self.plan.layers.get(&i) {
                                i = span.end;
                            }
                        }
                    }
                }
                CmdKind::LayerEnd => {
                    self.flush_batch(cur_view, None);
                    let layer = targets.pop().unwrap();
                    let begin = begin_idxs.pop();
                    let parent = targets.last().unwrap();
                    let (ptex, pview, pw, ph) = (parent.tex.clone(), parent.view, parent.dev_w, parent.dev_h);
                    cur_view = pview;
                    self.bind_target(&ptex, pview, pw, ph);
                    self.draw_composite(cmd, &layer, pview);
                    if layer.pooled.is_some() {
                        match begin {
                            Some(b) if self.plan.layers.get(&b).is_some_and(|s| s.cacheable) => self.cache_layer(b, layer),
                            _ => {
                                let mut layer = layer;
                                if let Some(p) = layer.pooled.take() {
                                    self.release_layer(p);
                                }
                            }
                        }
                    }
                }
                _ => {
                    self.emit_cmd(cmd, cur_view, dpr);
                }
            }
            i += 1;
        }
    }

    fn emit_cmd(&mut self, cmd: &Cmd, t: View, dpr: f32) {
        match cmd.kind {
            CmdKind::Rect => self.emit_rect(cmd),
            CmdKind::Shadow => self.emit_shadow(cmd),
            CmdKind::Text => self.emit_text(cmd, dpr),
            CmdKind::ShaderQuad => {
                self.flush_batch(t, None);
                self.draw_shader_quad(cmd, t);
            }
            CmdKind::Image => self.draw_image(cmd, t),
            _ => {}
        }
    }

    fn composite_cached(&mut self, end: &Cmd, begin: usize, parent: View) {
        self.flush_batch(parent, None);
        if let Some(cached) = self.layer_cache.remove(&begin) {
            self.draw_composite(end, &cached, parent);
            self.layer_cache.insert(begin, cached);
        }
    }

    /// Go `AnimationIsInvisible`: animation is running but nothing animated is on screen.
    pub fn animation_is_invisible(&self) -> bool {
        self.retained.as_ref().is_some_and(|dl| dl.wants_animation() && !dl.geom_animation && self.plan.rects.is_empty())
    }

    /// Go `AnimationEvery`: the frame interval the visible animations ask for (0 = every vsync).
    pub fn animation_every(&self) -> Duration {
        match &self.retained {
            Some(dl) if !dl.geom_animation => Duration::from_secs_f64(self.plan.every.max(0.0) as f64),
            _ => Duration::ZERO,
        }
    }

    /// Go `RenderPartial`: redraws only the animated rects of the retained list.
    pub fn render_partial(&mut self, background: Color, fr: &Frame<D::Texture>) -> bool {
        self.stats = FrameStats::default();
        if self.dev.lost() || self.failed {
            return false;
        }
        let Some(dl) = self.retained.clone() else { return false };
        if self.scene.is_none() || self.plan.rects.is_empty() || dl.geom_animation {
            return false;
        }
        if !self.scene_matches(fr) {
            return false;
        }
        if fr.dev_w as f32 / fr.view_w != self.last_dpr {
            return false;
        }
        self.frames.partial += 1;
        self.trim_layer_pool();
        self.sync_glyph_cache();
        self.time = fr.time;
        let dpr = self.last_dpr;
        self.count = 0;
        let rects = std::mem::take(&mut self.plan.rects);
        for d in &rects {
            self.partial_pass(&dl.cmds, *d, background, dpr);
        }
        self.stats.damage_rects = rects.len() as u32;
        self.plan.rects = rects;
        self.scene_scissor = None;
        self.blit(fr);
        true
    }

    fn partial_pass(&mut self, cmds: &[Cmd], d: Rect, background: Color, dpr: f32) {
        let scene = self.scene_target();
        let x0 = ((d.x * dpr).floor() as i32).max(0);
        let y0 = ((d.y * dpr).floor() as i32).max(0);
        let x1 = (((d.x + d.w) * dpr).ceil() as i32).min(scene.dev_w);
        let y1 = (((d.y + d.h) * dpr).ceil() as i32).min(scene.dev_h);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.scene_scissor = Some([x0, y0, x1 - x0, y1 - y0]);
        let sview = scene.view;
        self.bind_target(&scene.tex, scene.view, scene.dev_w, scene.dev_h);
        let mut targets = std::mem::take(&mut self.targets);
        targets.clear();
        targets.push(scene);
        // this is a draw because clears in explicit APIs ignore the scissor; bound the quad to
        // the scissored rect (inflated by 1 logical px) while keeping full-viewport clip so
        // clipCov stays identically 1.0 at every scissored pixel without binning full-screen tiles.
        let clip = Rect::new(-1.0, -1.0, sview.view_w + 2.0, sview.view_h + 2.0);
        let fill = Rect::new(
            x0 as f32 / dpr - 1.0,
            y0 as f32 / dpr - 1.0,
            (x1 - x0) as f32 / dpr + 2.0,
            (y1 - y0) as f32 / dpr + 2.0,
        );
        let mut opaque = background;
        opaque.a = 1.0;
        self.push_solid(fill, opaque, clip, 0.0);
        let mut i = 0;
        while i < cmds.len() {
            let cmd = &cmds[i];
            if cmd.kind == CmdKind::LayerBegin {
                let Some(span) = self.plan.layers.get(&i).copied() else {
                    i += 1;
                    continue;
                };
                if !gfx::overlaps(cmd.rect, d) {
                    i = span.end + 1;
                    continue;
                }
                if span.cacheable && self.layer_cache.contains_key(&i) {
                    self.composite_cached(&cmds[span.end], i, sview);
                    i = span.end + 1;
                    continue;
                }
                self.exec_range(cmds, i, span.end + 1, &mut targets, dpr);
                i = span.end + 1;
                continue;
            }
            if cmd.kind == CmdKind::LayerEnd {
                i += 1;
                continue;
            }
            if gfx::overlaps(gfx::painted_bounds(cmd), d) {
                self.emit_cmd(cmd, sview, dpr);
            }
            i += 1;
        }
        self.flush_batch(sview, None);
        targets.clear();
        self.targets = targets;
    }

    fn ensure_scene(&mut self, fr: &Frame<D::Texture>) -> bool {
        if let Some(s) = self.scene.as_mut() {
            if s.dev_w == fr.dev_w && s.dev_h == fr.dev_h {
                s.view_w = fr.view_w;
                s.view_h = fr.view_h;
                return true;
            }
        }
        if let Some(s) = self.scene.take() {
            self.dev.delete_texture(s.tex);
        }
        match self.dev.new_texture(fr.dev_w, fr.dev_h, Filter::Nearest) {
            Ok(tex) => {
                self.scene = Some(SceneFbo { tex, dev_w: fr.dev_w, dev_h: fr.dev_h, view_w: fr.view_w, view_h: fr.view_h });
                true
            }
            Err(e) => {
                self.fail(&e);
                false
            }
        }
    }

    fn scene_target(&self) -> Target<D::Texture> {
        let s = self.scene.as_ref().expect("scene");
        Target {
            tex: s.tex.clone(),
            view: View { origin_x: 0.0, origin_y: 0.0, view_w: s.view_w, view_h: s.view_h, flip_y: self.dev.flip_y(false) },
            dev_w: s.dev_w,
            dev_h: s.dev_h,
            pooled: None,
        }
    }

    /// The whole scene is copied because the window's backbuffer is undefined after a swap.
    fn blit(&mut self, fr: &Frame<D::Texture>) {
        self.last_target = Some(fr.target.clone());
        self.dev.set_scissor(None);
        self.dev.set_target(fr.target.as_ref(), fr.dev_w, fr.dev_h);
        if let Some(s) = self.scene.as_ref() {
            let tex = s.tex.clone();
            self.dev.copy(&tex);
        }
    }

    fn cache_layer(&mut self, begin: usize, t: Target<D::Texture>) {
        if let Some(mut old) = self.layer_cache.insert(begin, t) {
            if let Some(p) = old.pooled.take() {
                self.release_layer(p);
            }
        }
    }

    fn flush_layer_cache(&mut self) {
        if self.layer_cache.is_empty() {
            return;
        }
        let mut cache = std::mem::take(&mut self.layer_cache);
        for (_, mut t) in cache.drain() {
            if let Some(p) = t.pooled.take() {
                self.release_layer(p);
            }
        }
        self.layer_cache = cache;
    }

    fn draw_image(&mut self, cmd: &Cmd, t: View) {
        if cmd.rect.w <= 0.0 || cmd.rect.h <= 0.0 || cmd.clip.w <= 0.0 || cmd.clip.h <= 0.0 {
            return;
        }
        let e = self.images.get(&cmd.src, false);
        let (state, w, h, tex) = (e.state, e.w, e.h, e.tex.clone());
        if state != ImgState::Ready {
            let tint = if state == ImgState::Error { IMG_ERROR_TINT } else { IMG_PLACEHOLDER };
            self.push_rect(cmd.rect, cmd.radii, tint, Color::default(), 0.0, cmd.clip, cmd.clip_r);
            return;
        }
        self.flush_batch(t, None);
        let (quad, u0, v0, u1, v1) = fit_image(cmd.rect, w, h, cmd.fit);
        self.push_textured(quad, cmd.radii, gfx::WHITE, [u0, v0, u1, v1], cmd.clip, cmd.clip_r);
        self.flush_batch(t, tex.as_ref());
    }

    fn flush_batch(&mut self, t: View, tex: Option<&D::Texture>) {
        if self.count == 0 {
            return;
        }
        let (y0, y1) = self.atlas.take_dirty();
        if y1 > y0 {
            let stride = ATLAS_SIZE * 4;
            if let Err(e) = self.dev.write_texture(&self.tex, y0 as i32, &self.atlas.pixels()[y0 * stride..y1 * stride]) {
                self.fail(&e);
            }
        }
        if self.last_uber_view != Some(t) {
            self.prog.set("u_view", &[t.view_w, t.view_h]);
            self.prog.set("u_origin", &[t.origin_x, t.origin_y]);
            self.prog.set("u_flipY", &[t.flip_y]);
            self.last_uber_view = Some(t);
        }
        let tex = tex.unwrap_or(&self.tex);
        self.dev.draw(&self.prog, Some(tex), &self.data[..self.count * INSTANCE_FLOATS], self.count);
        self.stats.draw_calls += 1;
        self.stats.instances += self.count as u32;
        self.count = 0;
    }

    fn bind_target(&mut self, tex: &D::Texture, view: View, dev_w: i32, dev_h: i32) {
        self.cur = view;
        self.dev.set_target(Some(tex), dev_w, dev_h);
        let on_scene = self.scene.as_ref().is_some_and(|s| &s.tex == tex);
        if self.scene_scissor.is_some() && on_scene {
            self.dev.set_scissor(self.scene_scissor);
        } else {
            self.dev.set_scissor(None);
        }
    }

    fn acquire_layer(&mut self, rect: Rect, dpr: f32) -> Option<Target<D::Texture>> {
        let limit = self.dev.max_texture_size() as f64;
        let dev_w = limit.min(1f64.max(((rect.w * dpr) as f64).round())) as i32;
        let dev_h = limit.min(1f64.max(((rect.h * dpr) as f64).round())) as i32;
        let key = (dev_w, dev_h);
        let pooled = match self.layer_pool.get_mut(&key).and_then(|l| l.pop()) {
            Some(p) => {
                self.pool_bytes -= p.bytes;
                p
            }
            None => match self.dev.new_texture(dev_w, dev_h, Filter::Linear) {
                Ok(tex) => PooledLayer { tex, key, bytes: dev_w as usize * dev_h as usize * 4, released: 0 },
                Err(e) => {
                    self.fail(&e);
                    return None;
                }
            },
        };
        self.stats.layers += 1;
        Some(Target {
            tex: pooled.tex.clone(),
            view: View { origin_x: rect.x, origin_y: rect.y, view_w: rect.w, view_h: rect.h, flip_y: self.dev.flip_y(true) },
            dev_w,
            dev_h,
            pooled: Some(pooled),
        })
    }

    fn release_layer(&mut self, mut p: PooledLayer<D::Texture>) {
        p.released = self.frame_no;
        self.pool_bytes += p.bytes;
        self.layer_pool.entry(p.key).or_default().push(p);
    }

    fn clear_layer_pool(&mut self) {
        for (_, list) in self.layer_pool.drain() {
            for p in list {
                self.dev.delete_texture(p.tex);
            }
        }
        self.pool_bytes = 0;
    }

    fn trim_layer_pool(&mut self) {
        self.frame_no += 1;
        if self.pool_bytes == 0 {
            return;
        }
        let frame_no = self.frame_no;
        let dev = &mut self.dev;
        let mut freed = 0;
        self.layer_pool.retain(|_, list| {
            list.retain(|p| {
                if frame_no - p.released > LAYER_IDLE_FRAMES {
                    dev.delete_texture(p.tex.clone());
                    freed += p.bytes;
                    false
                } else {
                    true
                }
            });
            !list.is_empty()
        });
        self.pool_bytes -= freed;
        if self.pool_bytes <= MAX_POOL_BYTES {
            return;
        }
        self.trim_scratch.clear();
        for (key, list) in &self.layer_pool {
            for (i, p) in list.iter().enumerate() {
                self.trim_scratch.push((p.released, *key, i));
            }
        }
        self.trim_scratch.sort_by_key(|x| x.0);
        // remove oldest first; indices within a list shift, so match by release stamp
        let scratch = std::mem::take(&mut self.trim_scratch);
        for (released, key, _) in &scratch {
            if self.pool_bytes <= MAX_POOL_BYTES {
                break;
            }
            if let Some(list) = self.layer_pool.get_mut(key) {
                if let Some(pos) = list.iter().position(|p| p.released == *released) {
                    let p = list.remove(pos);
                    self.pool_bytes -= p.bytes;
                    self.dev.delete_texture(p.tex);
                }
                if list.is_empty() {
                    self.layer_pool.remove(key);
                }
            }
        }
        self.trim_scratch = scratch;
    }

    fn draw_composite(&mut self, cmd: &Cmd, layer: &Target<D::Texture>, parent: View) {
        let mut key = self.user_program(&cmd.frag, &cmd.uniforms, true);
        if key.is_none() {
            key = self.user_program(&Arc::from(PASSTHROUGH_FRAG), &gfx::Uniforms::new(), true);
        }
        let Some(key) = key else { return };
        let time = self.time;
        let up = self.user_progs.get_mut(&key).and_then(|u| u.pipe.as_mut()).unwrap();
        set_quad_uniforms(up, cmd.rect, [0.0, 0.0, 1.0, 1.0], parent, time);
        up.set("u_res", &[cmd.rect.w, cmd.rect.h]);
        for (k, v) in &cmd.uniforms {
            up.set(k, &[*v]);
        }
        let tex = layer.layer_tex().clone();
        self.dev.draw(up, Some(&tex), &[], 1);
        self.stats.draw_calls += 1;
    }

    fn draw_shader_quad(&mut self, cmd: &Cmd, t: View) {
        let Some(key) = self.user_program(&cmd.frag, &cmd.uniforms, false) else { return };
        let time = self.time;
        let up = self.user_progs.get_mut(&key).and_then(|u| u.pipe.as_mut()).unwrap();
        set_quad_uniforms(up, cmd.rect, cmd.uv, t, time);
        up.set("u_res", &[cmd.rect.w, cmd.rect.h]);
        for (k, v) in &cmd.uniforms {
            up.set(k, &[*v]);
        }
        if let Some(clock) = &cmd.clock {
            let get = |name: &str| cmd.uniforms.iter().find(|(k, _)| &**k == name).map(|(_, v)| *v).unwrap_or(0.0);
            let c = clock.lock().unwrap().advance(time, get(caution_wire::U_RATE), get(caution_wire::U_RATE_EASE));
            up.set("u_clock", &[c]);
        }
        self.dev.draw(up, None, &[], 1);
        self.stats.draw_calls += 1;
        self.stats.shader_quads += 1;
    }

    /// Go `userProgram`: compiled user pipelines cached by a hash of kind, sorted uniform names
    /// and source (failed compiles are cached too, as `None`), LRU-evicted past
    /// [`MAX_USER_PROGS`]. Returns the cache key of a usable program.
    fn user_program(&mut self, frag: &Arc<str>, uniforms: &gfx::Uniforms, with_content: bool) -> Option<u64> {
        let mut names: SmallVec<[&Arc<str>; 8]> = uniforms.iter().map(|(k, _)| k).collect();
        names.sort();
        names.dedup();
        let mut h = FxHasher::default();
        with_content.hash(&mut h);
        for n in &names {
            n.hash(&mut h);
            0u8.hash(&mut h);
        }
        frag.hash(&mut h);
        let key = h.finish();
        self.prog_tick += 1;
        if let Some(up) = self.user_progs.get_mut(&key) {
            let same = up.with_content == with_content
                && (Arc::ptr_eq(&up.frag, frag) || up.frag == *frag)
                && up.names.len() == names.len()
                && up.names.iter().zip(&names).all(|(a, b)| a == *b);
            if same {
                if up.pipe.is_some() {
                    up.used = self.prog_tick;
                    return Some(key);
                }
                return None;
            }
            // a hash collision: replace the entry
            if let Some(old) = self.user_progs.remove(&key).and_then(|u| u.pipe) {
                self.dev.delete_pipeline(old);
            }
        }
        if self.user_progs.len() >= MAX_USER_PROGS {
            let oldest = self.user_progs.iter().map(|(k, p)| (if p.pipe.is_some() { p.used } else { 0 }, *k)).min();
            if let Some((_, k)) = oldest {
                if let Some(old) = self.user_progs.remove(&k).and_then(|u| u.pipe) {
                    self.dev.delete_pipeline(old);
                }
            }
        }
        let strs: SmallVec<[&str; 8]> = names.iter().map(|n| &***n).collect();
        let pipe = match self.dev.new_pipeline(PipelineSpec::User { frag, names: &strs, with_content }) {
            Ok(p) => Some(p),
            Err(e) => {
                log::warn!("caution: custom shader failed to compile: {e}");
                None
            }
        };
        let ok = pipe.is_some();
        self.user_progs.insert(
            key,
            UserProgram { pipe, used: self.prog_tick, frag: frag.clone(), names: names.iter().map(|n| (*n).clone()).collect(), with_content },
        );
        ok.then_some(key)
    }

    fn clear_glyph_cache(&mut self) {
        for e in self.glyph_cache.iter_mut() {
            e.state = 0;
        }
        self.glyph_cache_gen = self.fonts.gen();
        self.glyph_cache_atlas_len = self.atlas.len();
    }

    #[inline]
    fn sync_glyph_cache(&mut self) {
        let g = self.fonts.gen();
        let len = self.atlas.len();
        if g != self.glyph_cache_gen || len != self.glyph_cache_atlas_len {
            self.clear_glyph_cache();
        }
    }

    #[inline]
    fn emit_rect(&mut self, cmd: &Cmd) {
        if cmd.rect.w <= 0.0 || cmd.rect.h <= 0.0 || cmd.clip.w <= 0.0 || cmd.clip.h <= 0.0 {
            return;
        }
        if cmd.crisp {
            self.push_solid(cmd.rect, cmd.color, cmd.clip, cmd.clip_r);
            return;
        }
        self.push_rect(cmd.rect, cmd.radii, cmd.color, cmd.border, cmd.border_width, cmd.clip, cmd.clip_r);
    }

    #[inline]
    fn emit_shadow(&mut self, cmd: &Cmd) {
        if cmd.rect.w <= 0.0 || cmd.rect.h <= 0.0 || cmd.clip.w <= 0.0 || cmd.clip.h <= 0.0 {
            return;
        }
        let d = self.alloc_inst();
        d[0] = cmd.rect.x;
        d[1] = cmd.rect.y;
        d[2] = cmd.rect.w;
        d[3] = cmd.rect.h;
        d[4] = cmd.radii.tl;
        d[5] = cmd.radii.tr;
        d[6] = cmd.radii.br;
        d[7] = cmd.radii.bl;
        d[8] = cmd.color.r;
        d[9] = cmd.color.g;
        d[10] = cmd.color.b;
        d[11] = cmd.color.a;
        d[12] = 0.0;
        d[13] = 0.0;
        d[14] = 0.0;
        d[15] = 0.0;
        d[16] = 0.0;
        d[17] = MODE_SHADOW as f32;
        d[18] = cmd.blur;
        d[19] = cmd.clip_r;
        d[20] = 0.0;
        d[21] = 0.0;
        d[22] = 0.0;
        d[23] = 0.0;
        d[24] = cmd.clip.x;
        d[25] = cmd.clip.y;
        d[26] = cmd.clip.w;
        d[27] = cmd.clip.h;
    }

    fn emit_text(&mut self, cmd: &Cmd, dpr: f32) {
        if cmd.clip.w <= 0.0 || cmd.clip.h <= 0.0 {
            return;
        }
        let run = self.shaper.shape(&cmd.font, dpr, &cmd.text);
        if run.glyphs.is_empty() {
            return;
        }
        let baseline = cmd.y + run.ascent;
        let pen_y = (baseline * dpr).round();
        let size = cmd.font.size;
        let size_bits = size.to_bits();
        let dpr_q = (dpr * 4.0) as i32;
        let needed = (self.count + run.glyphs.len()) * INSTANCE_FLOATS;
        if needed > self.data.len() {
            let mut n = self.data.len().max(4096 * INSTANCE_FLOATS);
            while n < needed {
                n *= 2;
            }
            self.data.resize(n, 0.0);
        }
        let clip = cmd.clip;
        let clip_r = cmd.clip_r;
        let cmd_color = cmd.color;
        for g in &run.glyphs {
            let Some(face) = g.face.as_ref() else { continue };
            let x_dev = (cmd.x + g.x) * dpr;
            let mut pen_x = x_dev.floor();
            let mut phase = ((x_dev - pen_x) as f64 * PHASES as f64).round() as i32;
            if phase >= PHASES {
                pen_x += 1.0;
                phase = 0;
            }
            let face_id = face.id();
            let phase_u8 = phase as u8;
            let slot = glyph_cache_slot(face_id, size_bits, dpr_q, g.gid, phase_u8);
            let entry = self.glyph_cache[slot];
            let cg = if entry.state != 0
                && entry.face == face_id
                && entry.size == size_bits
                && entry.dpr == dpr_q
                && entry.gid == g.gid
                && entry.phase == phase_u8
            {
                if entry.state == 1 {
                    continue;
                }
                entry.glyph
            } else {
                let glyph = loop {
                    match self.atlas.try_get(face, size, dpr, g.gid, phase) {
                        Ok(gl) => break gl,
                        Err(NeedsReset) => {
                            // Go's Atlas.OnReset: draw what still samples the old atlas first
                            let cur = self.cur;
                            self.flush_batch(cur, None);
                            self.atlas.reset();
                            self.clear_glyph_cache();
                        }
                    }
                };
                self.glyph_cache_atlas_len = self.atlas.len();
                match glyph {
                    None => {
                        self.glyph_cache[slot] = GlyphCacheEntry {
                            face: face_id,
                            size: size_bits,
                            dpr: dpr_q,
                            gid: g.gid,
                            phase: phase_u8,
                            state: 1,
                            glyph: CachedGlyph::default(),
                        };
                        continue;
                    }
                    Some(glyph) => {
                        let cg = CachedGlyph {
                            uv: [
                                glyph.x0 as f32 * INV_ATLAS_SIZE,
                                glyph.y0 as f32 * INV_ATLAS_SIZE,
                                glyph.x1 as f32 * INV_ATLAS_SIZE,
                                glyph.y1 as f32 * INV_ATLAS_SIZE,
                            ],
                            bx: glyph.bx as f32,
                            by: glyph.by as f32,
                            w: glyph.w as f32,
                            h: glyph.h as f32,
                            colored: glyph.colored,
                        };
                        self.glyph_cache[slot] = GlyphCacheEntry {
                            face: face_id,
                            size: size_bits,
                            dpr: dpr_q,
                            gid: g.gid,
                            phase: phase_u8,
                            state: 2,
                            glyph: cg,
                        };
                        cg
                    }
                }
            };
            let color = if cg.colored { gfx::WHITE } else { cmd_color };
            let o = self.count * INSTANCE_FLOATS;
            let d = &mut self.data[o..o + INSTANCE_FLOATS];
            d[0] = (pen_x + cg.bx) / dpr;
            d[1] = (pen_y + cg.by) / dpr;
            d[2] = cg.w / dpr;
            d[3] = cg.h / dpr;
            d[4] = 0.0;
            d[5] = 0.0;
            d[6] = 0.0;
            d[7] = 0.0;
            d[8] = color.r;
            d[9] = color.g;
            d[10] = color.b;
            d[11] = color.a;
            d[12] = 0.0;
            d[13] = 0.0;
            d[14] = 0.0;
            d[15] = 0.0;
            d[16] = 0.0;
            d[17] = MODE_TEXTURED as f32;
            d[18] = 0.0;
            d[19] = clip_r;
            d[20] = cg.uv[0];
            d[21] = cg.uv[1];
            d[22] = cg.uv[2];
            d[23] = cg.uv[3];
            d[24] = clip.x;
            d[25] = clip.y;
            d[26] = clip.w;
            d[27] = clip.h;
            self.count += 1;
        }
    }

    #[inline(always)]
    fn alloc_inst(&mut self) -> &mut [f32] {
        let next = (self.count + 1) * INSTANCE_FLOATS;
        if next > self.data.len() {
            let n = (self.data.len() * 2).max(next);
            self.data.resize(n, 0.0);
        }
        let o = self.count * INSTANCE_FLOATS;
        self.count += 1;
        &mut self.data[o..o + INSTANCE_FLOATS]
    }

    #[inline(always)]
    fn push_solid(&mut self, rect: Rect, color: Color, clip: Rect, clip_r: f32) {
        let d = self.alloc_inst();
        d[0] = rect.x;
        d[1] = rect.y;
        d[2] = rect.w;
        d[3] = rect.h;
        d[4] = 0.0;
        d[5] = 0.0;
        d[6] = 0.0;
        d[7] = 0.0;
        d[8] = color.r;
        d[9] = color.g;
        d[10] = color.b;
        d[11] = color.a;
        d[12] = 0.0;
        d[13] = 0.0;
        d[14] = 0.0;
        d[15] = 0.0;
        d[16] = 0.0;
        d[17] = MODE_SOLID as f32;
        d[18] = 0.0;
        d[19] = clip_r;
        d[20] = 0.0;
        d[21] = 0.0;
        d[22] = 0.0;
        d[23] = 0.0;
        d[24] = clip.x;
        d[25] = clip.y;
        d[26] = clip.w;
        d[27] = clip.h;
    }

    #[inline(always)]
    fn push_rect(&mut self, rect: Rect, radii: Corners, color: Color, border: Color, border_width: f32, clip: Rect, clip_r: f32) {
        let d = self.alloc_inst();
        d[0] = rect.x;
        d[1] = rect.y;
        d[2] = rect.w;
        d[3] = rect.h;
        d[4] = radii.tl;
        d[5] = radii.tr;
        d[6] = radii.br;
        d[7] = radii.bl;
        d[8] = color.r;
        d[9] = color.g;
        d[10] = color.b;
        d[11] = color.a;
        d[12] = border.r;
        d[13] = border.g;
        d[14] = border.b;
        d[15] = border.a;
        d[16] = border_width;
        d[17] = MODE_RECT as f32;
        d[18] = 0.0;
        d[19] = clip_r;
        d[20] = 0.0;
        d[21] = 0.0;
        d[22] = 0.0;
        d[23] = 0.0;
        d[24] = clip.x;
        d[25] = clip.y;
        d[26] = clip.w;
        d[27] = clip.h;
    }

    #[inline(always)]
    fn push_textured(&mut self, rect: Rect, radii: Corners, color: Color, uv: [f32; 4], clip: Rect, clip_r: f32) {
        let d = self.alloc_inst();
        d[0] = rect.x;
        d[1] = rect.y;
        d[2] = rect.w;
        d[3] = rect.h;
        d[4] = radii.tl;
        d[5] = radii.tr;
        d[6] = radii.br;
        d[7] = radii.bl;
        d[8] = color.r;
        d[9] = color.g;
        d[10] = color.b;
        d[11] = color.a;
        d[12] = 0.0;
        d[13] = 0.0;
        d[14] = 0.0;
        d[15] = 0.0;
        d[16] = 0.0;
        d[17] = MODE_TEXTURED as f32;
        d[18] = 0.0;
        d[19] = clip_r;
        d[20] = uv[0];
        d[21] = uv[1];
        d[22] = uv[2];
        d[23] = uv[3];
        d[24] = clip.x;
        d[25] = clip.y;
        d[26] = clip.w;
        d[27] = clip.h;
    }

    /// Go `PoolSizes`.
    pub fn pool_sizes(&self) -> (usize, usize, usize) {
        let layers = self.layer_pool.values().map(|l| l.len()).sum();
        (layers, self.pool_bytes, self.user_progs.len())
    }
}

fn set_quad_uniforms<P: Pipeline>(p: &mut P, rect: Rect, uv: [f32; 4], t: View, time: f32) {
    p.set("u_rect", &[rect.x, rect.y, rect.w, rect.h]);
    p.set("u_uvrect", &uv);
    p.set("u_view", &[t.view_w, t.view_h]);
    p.set("u_origin", &[t.origin_x, t.origin_y]);
    p.set("u_flipY", &[t.flip_y]);
    p.set("u_time", &[time]);
    p.set("u_clock", &[0.0]);
}

#[cfg(test)]
mod tests;
