//! Damage planning and retained display-list comparison, matching Go gfx/damage.go.
use crate::*;
use std::collections::HashMap;
use std::sync::Arc;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayerSpan {
    pub end: usize,
    pub cacheable: bool,
}
#[derive(Clone, Debug, Default)]
pub struct DamagePlan {
    pub rects: Vec<Rect>,
    pub layers: HashMap<usize, LayerSpan>,
    pub every: f32,
}
pub const MAX_DAMAGE_RECTS: usize = 12;
pub fn plan_damage(dl: &DisplayList, view: Rect) -> DamagePlan {
    let mut plan = DamagePlan::default();
    let mut open = Vec::new();
    let mut cacheable = HashMap::new();
    let mut uncapped = false;
    for (i, c) in dl.cmds.iter().enumerate() {
        match c.kind {
            CmdKind::LayerBegin => {
                open.push(i);
                cacheable.insert(i, true);
                continue;
            }
            CmdKind::LayerEnd => {
                let Some(begin) = open.pop() else { continue };
                plan.layers.insert(
                    begin,
                    LayerSpan {
                        end: i,
                        cacheable: cacheable[&begin],
                    },
                );
            }
            CmdKind::ShaderQuad => {}
            _ => continue,
        }
        if !c.animated {
            continue;
        }
        for b in &open {
            cacheable.insert(*b, false);
        }
        let r = intersect(
            open.first().map(|b| dl.cmds[*b].rect).unwrap_or(c.rect),
            view,
        );
        if r.w <= 0. || r.h <= 0. {
            continue;
        }
        plan.rects.push(r);
        if c.fps <= 0. {
            uncapped = true;
        } else {
            let d = 1. / c.fps;
            if plan.every == 0. || d < plan.every {
                plan.every = d;
            }
        }
    }
    plan.rects = merge_rects(plan.rects);
    if uncapped {
        plan.every = 0.;
    }
    plan
}
fn bounding_box(rs: &[Rect]) -> Rect {
    rs[1..].iter().fold(rs[0], |a, &b| union(a, b))
}
fn merge_rects_slice(rs: &mut [Rect], len: &mut usize) {
    if *len <= 1 {
        return;
    }
    loop {
        let mut pair = None;
        'search: for i in 0..*len {
            for j in i + 1..*len {
                if overlaps(rs[i], rs[j]) {
                    pair = Some((i, j));
                    break 'search;
                }
            }
        }
        let Some((i, j)) = pair else { break };
        rs[i] = union(rs[i], rs[j]);
        rs.copy_within(j + 1..*len, j);
        *len -= 1;
    }
    if *len > MAX_DAMAGE_RECTS {
        rs[0] = bounding_box(&rs[..*len]);
        *len = 1;
    }
}
pub fn merge_rects(mut rs: Vec<Rect>) -> Vec<Rect> {
    let mut len = rs.len();
    merge_rects_slice(&mut rs, &mut len);
    rs.truncate(len);
    rs
}
#[inline]
pub fn text_ink(f: &Font) -> f32 {
    f.size.max(2.)
}
#[inline]
pub fn painted_bounds(c: &Cmd) -> Rect {
    match c.kind {
        CmdKind::Text => {
            if c.rect.w > 0. && c.rect.h > 0. {
                intersect(inflate(c.rect, text_ink(&c.font)), inflate(c.clip, 1.))
            } else {
                inflate(c.clip, 1.)
            }
        }
        CmdKind::Shadow => intersect(inflate(c.rect, c.blur * 2.5 + 1.), inflate(c.clip, 1.)),
        CmdKind::ShaderQuad | CmdKind::LayerBegin | CmdKind::LayerEnd => c.rect,
        _ => intersect(inflate(c.rect, 1.), inflate(c.clip, 1.)),
    }
}
#[inline]
fn clock_eq(
    a: &Option<Arc<std::sync::Mutex<Clock>>>,
    b: &Option<Arc<std::sync::Mutex<Clock>>>,
) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        (None, None) => true,
        _ => false,
    }
}
#[inline]
fn uniforms_eq(a: &Uniforms, b: &Uniforms) -> bool {
    a.len() == b.len()
        && (a.is_empty()
            || a.iter().all(|(k, v)| {
                b.iter().any(|(bk, bv)| arc_str_eq(bk, k) && bv == v)
            }))
}
#[inline]
fn uv_eq(a: &[f32; 4], b: &[f32; 4]) -> bool {
    (a[0] == b[0]) & (a[1] == b[1]) & (a[2] == b[2]) & (a[3] == b[3])
}
#[inline]
pub fn cmd_equal(a: &Cmd, b: &Cmd) -> bool {
    if a.kind != b.kind || a.rect != b.rect {
        return false;
    }
    ((a.clip == b.clip)
        & (a.color == b.color)
        & (a.radii == b.radii)
        & (a.border == b.border)
        & (a.clip_r == b.clip_r)
        & (a.border_width == b.border_width)
        & (a.x == b.x)
        & (a.y == b.y)
        & (a.blur == b.blur)
        & (a.fps == b.fps)
        & (a.crisp == b.crisp)
        & (a.animated == b.animated)
        & (a.fit == b.fit)
        & uv_eq(&a.uv, &b.uv))
        && a.font == b.font
        && arc_str_eq(&a.text, &b.text)
        && arc_str_eq(&a.src, &b.src)
        && arc_str_eq(&a.frag, &b.frag)
        && clock_eq(&a.clock, &b.clock)
        && uniforms_eq(&a.uniforms, &b.uniforms)
}
/// Kind-dispatched equality for `diff_damage`: compares only the fields that affect
/// rendering for `a.kind`, skipping cold fields (e.g. `font`/`text`/`src`/`frag`/`uniforms`
/// on `CmdKind::Rect`).
#[inline]
fn cmd_equal_diff(a: &Cmd, b: &Cmd) -> bool {
    if a.kind != b.kind || a.rect != b.rect {
        return false;
    }
    match a.kind {
        CmdKind::Rect => {
            (a.clip == b.clip)
                & (a.color == b.color)
                & (a.radii == b.radii)
                & (a.border == b.border)
                & (a.clip_r == b.clip_r)
                & (a.border_width == b.border_width)
                & (a.crisp == b.crisp)
        }
        CmdKind::Text => {
            (a.clip == b.clip)
                & (a.color == b.color)
                & (a.clip_r == b.clip_r)
                & (a.x == b.x)
                & (a.y == b.y)
                && a.font == b.font
                && arc_str_eq(&a.text, &b.text)
        }
        CmdKind::Shadow => {
            (a.clip == b.clip)
                & (a.color == b.color)
                & (a.radii == b.radii)
                & (a.clip_r == b.clip_r)
                & (a.blur == b.blur)
        }
        CmdKind::Image => {
            (a.clip == b.clip)
                & (a.radii == b.radii)
                & (a.clip_r == b.clip_r)
                & (a.fit == b.fit)
                & uv_eq(&a.uv, &b.uv)
                && arc_str_eq(&a.src, &b.src)
        }
        CmdKind::LayerBegin => {
            (a.clip == b.clip)
                & (a.radii == b.radii)
                & (a.clip_r == b.clip_r)
                & (a.animated == b.animated)
        }
        CmdKind::LayerEnd | CmdKind::ShaderQuad => {
            (a.clip == b.clip)
                & (a.clip_r == b.clip_r)
                & (a.animated == b.animated)
                & (a.fps == b.fps)
                & uv_eq(&a.uv, &b.uv)
                && clock_eq(&a.clock, &b.clock)
                && arc_str_eq(&a.frag, &b.frag)
                && uniforms_eq(&a.uniforms, &b.uniforms)
        }
    }
}
#[inline]
fn is_layer(k: CmdKind) -> bool {
    matches!(k, CmdKind::LayerBegin | CmdKind::LayerEnd)
}
#[inline]
fn track(open: &mut Vec<usize>, kind: CmdKind, i: usize) {
    match kind {
        CmdKind::LayerBegin => open.push(i),
        CmdKind::LayerEnd => {
            open.pop();
        }
        _ => {}
    }
}
const MAX_DIFF_RECTS: usize = 64;
#[allow(clippy::large_enum_variant)]
enum DamageRects {
    /// Lazy empty state: avoids zeroing the inline stack buffer on clean frames.
    Empty,
    Inline {
        buf: [Rect; MAX_DIFF_RECTS + 1],
        len: usize,
    },
    Heap(Vec<Rect>),
}
impl DamageRects {
    #[inline]
    fn from_animated(animated: &[Rect]) -> Self {
        if animated.is_empty() {
            Self::Empty
        } else if animated.len() <= MAX_DIFF_RECTS {
            let mut buf = [Rect::default(); MAX_DIFF_RECTS + 1];
            buf[..animated.len()].copy_from_slice(animated);
            Self::Inline {
                buf,
                len: animated.len(),
            }
        } else {
            Self::Heap(animated.to_vec())
        }
    }
    /// Appends the damaged rect for `cmds[i]`, collapsing when > 64 rects.
    /// Returns `true` when the single pushed/collapsed rect alone guarantees the
    /// final merged area exceeds `early_limit` (so the caller can bail out early).
    #[inline]
    fn add(
        &mut self,
        cmds: &[Cmd],
        open: &[usize],
        i: usize,
        view: Rect,
        early_limit: f32,
    ) -> bool {
        let r = intersect(
            open.first()
                .map(|b| cmds[*b].rect)
                .unwrap_or_else(|| painted_bounds(&cmds[i])),
            view,
        );
        if r.w <= 0. || r.h <= 0. {
            return false;
        }
        if r.w * r.h > early_limit {
            return true;
        }
        match self {
            Self::Empty => {
                let mut buf = [Rect::default(); MAX_DIFF_RECTS + 1];
                buf[0] = r;
                *self = Self::Inline { buf, len: 1 };
                false
            }
            Self::Inline { buf, len } => {
                buf[*len] = r;
                *len += 1;
                if *len > MAX_DIFF_RECTS {
                    let box_ = bounding_box(&buf[..*len]);
                    buf[0] = box_;
                    *len = 1;
                    box_.w * box_.h > early_limit
                } else {
                    false
                }
            }
            Self::Heap(out) => {
                out.push(r);
                if out.len() > MAX_DIFF_RECTS {
                    let box_ = bounding_box(out);
                    out.clear();
                    out.push(box_);
                    box_.w * box_.h > early_limit
                } else {
                    false
                }
            }
        }
    }
    #[inline]
    fn finish(self, area_limit: f32) -> Option<Vec<Rect>> {
        match self {
            Self::Empty => {
                if 0.0 > area_limit {
                    None
                } else {
                    Some(Vec::new())
                }
            }
            Self::Inline { mut buf, mut len } => {
                merge_rects_slice(&mut buf, &mut len);
                let slice = &buf[..len];
                if slice.iter().map(|r| r.w * r.h).sum::<f32>() > area_limit {
                    None
                } else {
                    Some(slice.to_vec())
                }
            }
            Self::Heap(out) => {
                let rects = merge_rects(out);
                if rects.iter().map(|r| r.w * r.h).sum::<f32>() > area_limit {
                    None
                } else {
                    Some(rects)
                }
            }
        }
    }
}
/// `None` requests a full repaint; `Some([])` is a clean retained frame.
pub fn diff_damage(
    prev: Option<&DisplayList>,
    next: Option<&DisplayList>,
    view: Rect,
    animated: &[Rect],
) -> Option<Vec<Rect>> {
    let (prev, next) = (prev?, next?);
    let area_limit = 0.6 * view.w * view.h;
    if std::ptr::eq(prev, next) {
        return DamageRects::from_animated(animated).finish(area_limit);
    }
    let early_limit =
        if area_limit > 0.0 && animated.iter().all(|r| r.w >= 0.0 && r.h >= 0.0) {
            area_limit * 1.0001
        } else {
            f32::INFINITY
        };
    let (pc, nc) = (&prev.cmds, &next.cmds);
    let mut rects = DamageRects::from_animated(animated);
    if pc.len() == nc.len() {
        let (mut po, mut no) = (Vec::new(), Vec::new());
        for (i, (p, n)) in pc.iter().zip(nc.iter()).enumerate() {
            if cmd_equal_diff(p, n) {
                if is_layer(p.kind) {
                    track(&mut po, p.kind, i);
                    track(&mut no, n.kind, i);
                }
                continue;
            }
            if is_layer(p.kind) != is_layer(n.kind) {
                return None;
            }
            if rects.add(pc, &po, i, view, early_limit)
                || rects.add(nc, &no, i, view, early_limit)
            {
                return None;
            }
            if is_layer(p.kind) {
                track(&mut po, p.kind, i);
                track(&mut no, n.kind, i);
            }
        }
    } else {
        let n = pc.len().min(nc.len());
        let (mut p, mut s) = (0, 0);
        while p < n && cmd_equal_diff(&pc[p], &nc[p]) {
            p += 1;
        }
        while s < n - p && cmd_equal_diff(&pc[pc.len() - 1 - s], &nc[nc.len() - 1 - s]) {
            s += 1;
        }
        if pc[p..pc.len() - s]
            .iter()
            .chain(&nc[p..nc.len() - s])
            .any(|c| is_layer(c.kind))
        {
            return None;
        }
        for cmds in [pc, nc] {
            let mut open = Vec::new();
            for i in 0..cmds.len() - s {
                if i >= p && rects.add(cmds, &open, i, view, early_limit) {
                    return None;
                }
                if is_layer(cmds[i].kind) {
                    track(&mut open, cmds[i].kind, i);
                }
            }
        }
    }
    rects.finish(area_limit)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    fn view() -> Rect {
        r(0., 0., 1000., 700.)
    }
    fn cmd(kind: CmdKind, rect: Rect) -> Cmd {
        Cmd {
            kind,
            rect,
            clip: r(-1e6, -1e6, 2e6, 2e6),
            ..Default::default()
        }
    }
    fn dl(cmds: Vec<Cmd>) -> DisplayList {
        DisplayList {
            cmds,
            ..Default::default()
        }
    }
    fn quad(rect: Rect, fps: f32) -> Cmd {
        Cmd {
            animated: true,
            fps,
            ..cmd(CmdKind::ShaderQuad, rect)
        }
    }
    #[test]
    fn plan_quad_static_merge_clamp() {
        let d = dl(vec![
            cmd(CmdKind::Rect, view()),
            quad(r(100., 100., 200., 150.), 0.),
            cmd(CmdKind::ShaderQuad, r(600., 50., 50., 50.)),
        ]);
        let p = plan_damage(&d, view());
        assert_eq!(p.rects, vec![r(100., 100., 200., 150.)]);
        assert!(p.layers.is_empty());
        let d = dl(vec![
            cmd(CmdKind::LayerBegin, r(10., 10., 50., 50.)),
            cmd(CmdKind::Text, r(12., 12., 0., 0.)),
            cmd(CmdKind::LayerEnd, r(10., 10., 50., 50.)),
        ]);
        let p = plan_damage(&d, view());
        assert!(p.rects.is_empty());
        assert_eq!(
            p.layers[&0],
            LayerSpan {
                end: 2,
                cacheable: true
            }
        );
        assert_eq!(
            merge_rects(vec![
                r(0., 0., 100., 100.),
                r(50., 50., 100., 100.),
                r(500., 500., 40., 40.)
            ]),
            vec![r(0., 0., 150., 150.), r(500., 500., 40., 40.)]
        );
        assert_eq!(
            plan_damage(&dl(vec![quad(r(950., 650., 200., 200.), 0.)]), view()).rects,
            vec![r(950., 650., 50., 50.)]
        );
        let rs = (0..13)
            .map(|i| r(i as f32 * 70., i as f32 * 50., 10., 10.))
            .collect();
        assert_eq!(merge_rects(rs), vec![r(0., 0., 850., 610.)]);
    }
    #[test]
    fn plan_nested_cache_and_composites() {
        let outer = r(0., 0., 500., 500.);
        let inner = r(10., 10., 50., 50.);
        let begin = |r| cmd(CmdKind::LayerBegin, r);
        let end = |r, animated| Cmd {
            animated,
            ..cmd(CmdKind::LayerEnd, r)
        };
        let p = plan_damage(
            &dl(vec![
                begin(outer),
                begin(inner),
                quad(r(20., 20., 10., 10.), 0.),
                end(inner, false),
                end(outer, false),
            ]),
            view(),
        );
        assert_eq!(p.rects, vec![outer]);
        assert!(!p.layers[&0].cacheable && !p.layers[&1].cacheable);
        let p = plan_damage(
            &dl(vec![
                begin(outer),
                begin(inner),
                cmd(CmdKind::Text, inner),
                end(inner, true),
                end(outer, false),
            ]),
            view(),
        );
        assert_eq!(p.rects, vec![outer]);
        assert!(!p.layers[&0].cacheable);
        assert!(p.layers[&1].cacheable);
        let p = plan_damage(
            &dl(vec![
                begin(outer),
                cmd(CmdKind::Text, inner),
                end(outer, true),
            ]),
            view(),
        );
        assert!(p.layers[&0].cacheable);
        assert_eq!(p.rects, vec![outer]);
    }
    #[test]
    fn plan_every() {
        for (fps, want) in [
            (vec![], 0.),
            (vec![20.], 1. / 20.),
            (vec![20., 30.], 1. / 30.),
            (vec![20., 0.], 0.),
        ] {
            let d = dl(fps
                .iter()
                .enumerate()
                .map(|(i, &fps)| quad(r(i as f32 * 50., 0., 10., 10.), fps))
                .collect());
            assert_eq!(plan_damage(&d, view()).every, want);
        }
        let p = plan_damage(
            &dl(vec![
                quad(r(0., 0., 10., 10.), 20.),
                quad(r(2000., 0., 10., 10.), 0.),
            ]),
            view(),
        );
        assert_eq!(p.every, 1. / 20.);
    }
    #[test]
    fn bounds() {
        assert_eq!(
            painted_bounds(&Cmd {
                blur: 10.,
                ..cmd(CmdKind::Shadow, r(100., 100., 50., 50.))
            }),
            r(74., 74., 102., 102.)
        );
        assert_eq!(
            painted_bounds(&cmd(CmdKind::Rect, r(10., 10., 20., 20.))),
            r(9., 9., 22., 22.)
        );
        let text = Cmd {
            clip: r(50., 50., 100., 20.),
            ..cmd(CmdKind::Text, Rect::default())
        };
        assert!(overlaps(painted_bounds(&text), r(140., 60., 5., 5.)));
        assert!(!overlaps(painted_bounds(&text), r(400., 400., 5., 5.)));
        assert_eq!(
            painted_bounds(&cmd(CmdKind::ShaderQuad, r(100., 100., 50., 50.))),
            r(100., 100., 50., 50.)
        );
    }
    #[test]
    fn diff_clean_change_insert_animated() {
        let a = dl(vec![cmd(CmdKind::Rect, r(100., 200., 40., 20.))]);
        let b = dl(vec![cmd(CmdKind::Rect, r(100., 300., 40., 20.))]);
        assert_eq!(diff_damage(Some(&a), Some(&a), view(), &[]), Some(vec![]));
        assert_eq!(
            diff_damage(Some(&a), Some(&b), view(), &[]),
            Some(vec![r(99., 199., 42., 22.), r(99., 299., 42., 22.)])
        );
        let mut b = dl(vec![cmd(CmdKind::Rect, r(300., 300., 20., 20.))]);
        b.cmds.extend(a.cmds.clone());
        assert_eq!(
            diff_damage(Some(&a), Some(&b), view(), &[]),
            Some(vec![r(299., 299., 22., 22.)])
        );
        let rs = [r(10., 10., 30., 30.)];
        assert_eq!(
            diff_damage(Some(&a), Some(&a), view(), &rs),
            Some(rs.to_vec())
        );
        assert!(diff_damage(None, Some(&a), view(), &[]).is_none());
    }
    #[test]
    fn diff_layer_and_whole_screen() {
        let outer = r(100., 100., 200., 200.);
        let a = dl(vec![
            cmd(CmdKind::LayerBegin, outer),
            cmd(CmdKind::Rect, r(130., 130., 10., 10.)),
            cmd(CmdKind::LayerEnd, outer),
        ]);
        let mut b = dl(a.cmds.clone());
        b.cmds[1].rect.x += 10.;
        assert_eq!(
            diff_damage(Some(&a), Some(&b), view(), &[]),
            Some(vec![outer])
        );
        let a = dl(vec![]);
        assert!(diff_damage(Some(&a), Some(&b), view(), &[]).is_none());
        let a = dl(vec![cmd(CmdKind::Rect, view())]);
        let mut b = dl(a.cmds.clone());
        b.cmds[0].crisp = true;
        assert!(diff_damage(Some(&a), Some(&b), view(), &[]).is_none());
    }
    #[test]
    fn equality_uniform_order_and_clock_identity() {
        let mut a = cmd(CmdKind::Rect, view());
        a.uniforms.push((Arc::from("a"), 1.));
        a.uniforms.push((Arc::from("b"), 2.));
        let mut b = a.clone();
        b.uniforms.reverse();
        assert!(cmd_equal(&a, &b));
        b.uniforms[0].1 = 3.;
        assert!(!cmd_equal(&a, &b));
        let mut b = a.clone();
        b.fps = 1.;
        assert!(!cmd_equal(&a, &b));
    }
}
#[cfg(test)]
mod equality_fields {
    use super::*;
    #[test]
    fn every_command_field_matters() {
        let base = Cmd::default();
        macro_rules! check {
            ($field:ident,$value:expr) => {{
                let mut other = base.clone();
                other.$field = $value;
                assert!(!cmd_equal(&base, &other), "ignored {}", stringify!($field));
            }};
        }
        check!(kind, CmdKind::Text);
        check!(rect, r(1., 0., 0., 0.));
        check!(radii, corner_radius(1.));
        check!(clip, r(1., 0., 0., 0.));
        check!(clip_r, 1.);
        check!(animated, true);
        check!(fps, 1.);
        check!(color, WHITE);
        check!(border, WHITE);
        check!(border_width, 1.);
        check!(blur, 1.);
        check!(crisp, true);
        check!(x, 1.);
        check!(y, 1.);
        check!(text, Arc::from("x"));
        check!(font, new_font(12., FontOpts::default()));
        check!(src, Arc::from("x"));
        check!(fit, Fit::Cover);
        check!(frag, Arc::from("x"));
        check!(uniforms, [(Arc::from("u"), 1.)].into_iter().collect());
        check!(uv, [1.; 4]);
        check!(
            clock,
            Some(Arc::new(std::sync::Mutex::new(Clock::default())))
        );
    }
    #[test]
    fn clock_pointer_identity() {
        let mut a = Cmd::default();
        a.clock = Some(Arc::new(std::sync::Mutex::new(Clock::default())));
        let mut b = a.clone();
        assert!(cmd_equal(&a, &b));
        b.clock = Some(Arc::new(std::sync::Mutex::new(Clock::default())));
        assert!(!cmd_equal(&a, &b));
    }
    #[test]
    fn text_measurement_padding_and_layer_fps() {
        let c = Cmd {
            kind: CmdKind::Text,
            rect: r(10., 20., 30., 40.),
            font: new_font(12., FontOpts::default()),
            clip: NO_CLIP,
            ..Default::default()
        };
        assert_eq!(painted_bounds(&c), r(-2., 8., 54., 64.));
        let dl = DisplayList {
            cmds: vec![
                Cmd {
                    kind: CmdKind::LayerBegin,
                    rect: r(0., 0., 10., 10.),
                    ..Default::default()
                },
                Cmd {
                    kind: CmdKind::LayerEnd,
                    rect: r(0., 0., 10., 10.),
                    animated: true,
                    fps: 15.,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(plan_damage(&dl, r(0., 0., 100., 100.)).every, 1. / 15.);
    }
    #[test]
    fn arc_str_eq_all_lengths() {
        for len in [0usize, 1, 2, 3, 4, 5, 7, 8, 10, 15, 16, 17, 24, 32, 33, 64] {
            let s: String = (0..len).map(|i| (b'a' + (i % 26) as u8) as char).collect();
            let a: Arc<str> = Arc::from(s.as_str());
            let b: Arc<str> = Arc::from(s.as_str());
            assert!(arc_str_eq(&a, &a));
            assert!(arc_str_eq(&a, &b));
            if len > 0 {
                for pos in [0, len / 2, len - 1] {
                    let mut bytes = s.as_bytes().to_vec();
                    bytes[pos] ^= 1;
                    let c: Arc<str> = Arc::from(std::str::from_utf8(&bytes).unwrap());
                    assert!(!arc_str_eq(&a, &c), "len={len} pos={pos}");
                }
            }
            let longer: Arc<str> = Arc::from(format!("{s}z").as_str());
            assert!(!arc_str_eq(&a, &longer), "len={len}");
        }
    }
    #[test]
    fn diff_detects_all_active_fields_per_kind() {
        let view = r(0., 0., 1000., 700.);
        let check_diff = |base: Cmd, mutated: Cmd, label: &str| {
            assert!(!cmd_equal_diff(&base, &mutated), "cmd_equal_diff ignored {label}");
            assert!(!cmd_equal(&base, &mutated), "cmd_equal ignored {label}");
            assert!(cmd_equal_diff(&base, &base.clone()), "self eq failed {label}");
        };
        let mut rect = Cmd {
            kind: CmdKind::Rect,
            rect: r(10., 10., 40., 20.),
            clip: NO_CLIP,
            ..Default::default()
        };
        rect.color = WHITE;
        for (label, f) in [
            ("rect.rect", Box::new(|c: &mut Cmd| c.rect.x += 1.) as Box<dyn Fn(&mut Cmd)>),
            ("rect.clip", Box::new(|c: &mut Cmd| c.clip.x += 1.)),
            ("rect.clip_r", Box::new(|c: &mut Cmd| c.clip_r = 4.)),
            ("rect.color", Box::new(|c: &mut Cmd| c.color = BLACK)),
            ("rect.radii", Box::new(|c: &mut Cmd| c.radii = corner_radius(3.))),
            ("rect.border", Box::new(|c: &mut Cmd| c.border = WHITE)),
            ("rect.border_width", Box::new(|c: &mut Cmd| c.border_width = 2.)),
            ("rect.crisp", Box::new(|c: &mut Cmd| c.crisp = true)),
        ] {
            let mut m = rect.clone();
            f(&mut m);
            check_diff(rect.clone(), m, label);
        }
        let shadow = Cmd {
            kind: CmdKind::Shadow,
            rect: r(10., 10., 40., 20.),
            clip: NO_CLIP,
            blur: 8.,
            ..Default::default()
        };
        for (label, f) in [
            ("shadow.blur", Box::new(|c: &mut Cmd| c.blur = 9.) as Box<dyn Fn(&mut Cmd)>),
            ("shadow.color", Box::new(|c: &mut Cmd| c.color = WHITE)),
            ("shadow.radii", Box::new(|c: &mut Cmd| c.radii = corner_radius(2.))),
        ] {
            let mut m = shadow.clone();
            f(&mut m);
            check_diff(shadow.clone(), m, label);
        }
        let text = Cmd {
            kind: CmdKind::Text,
            rect: r(10., 10., 80., 16.),
            clip: NO_CLIP,
            x: 10.,
            y: 22.,
            text: Arc::from("hello world"),
            font: new_font(12., FontOpts::default()),
            color: WHITE,
            ..Default::default()
        };
        for (label, f) in [
            ("text.x", Box::new(|c: &mut Cmd| c.x += 1.) as Box<dyn Fn(&mut Cmd)>),
            ("text.y", Box::new(|c: &mut Cmd| c.y += 1.)),
            ("text.text", Box::new(|c: &mut Cmd| c.text = Arc::from("hello worle"))),
            ("text.font", Box::new(|c: &mut Cmd| c.font = new_font(14., FontOpts::default()))),
            ("text.color", Box::new(|c: &mut Cmd| c.color = BLACK)),
        ] {
            let mut m = text.clone();
            f(&mut m);
            check_diff(text.clone(), m, label);
        }
        let img = Cmd {
            kind: CmdKind::Image,
            rect: r(10., 10., 40., 40.),
            clip: NO_CLIP,
            src: Arc::from("a.png"),
            fit: Fit::Contain,
            ..Default::default()
        };
        for (label, f) in [
            ("img.src", Box::new(|c: &mut Cmd| c.src = Arc::from("b.png")) as Box<dyn Fn(&mut Cmd)>),
            ("img.fit", Box::new(|c: &mut Cmd| c.fit = Fit::Cover)),
            ("img.radii", Box::new(|c: &mut Cmd| c.radii = corner_radius(4.))),
        ] {
            let mut m = img.clone();
            f(&mut m);
            check_diff(img.clone(), m, label);
        }
        let quad = Cmd {
            kind: CmdKind::ShaderQuad,
            rect: r(10., 10., 40., 40.),
            frag: Arc::from("f"),
            animated: true,
            fps: 30.,
            uv: [0., 0., 1., 1.],
            uniforms: vec![(Arc::from("u"), 1.)],
            clock: Some(Arc::new(std::sync::Mutex::new(Clock::default()))),
            ..Default::default()
        };
        for (label, f) in [
            ("quad.frag", Box::new(|c: &mut Cmd| c.frag = Arc::from("g")) as Box<dyn Fn(&mut Cmd)>),
            ("quad.animated", Box::new(|c: &mut Cmd| c.animated = false)),
            ("quad.fps", Box::new(|c: &mut Cmd| c.fps = 60.)),
            ("quad.uv", Box::new(|c: &mut Cmd| c.uv[2] = 0.5)),
            ("quad.uniforms", Box::new(|c: &mut Cmd| c.uniforms[0].1 = 2.)),
            (
                "quad.clock",
                Box::new(|c: &mut Cmd| {
                    c.clock = Some(Arc::new(std::sync::Mutex::new(Clock::default())))
                }),
            ),
        ] {
            let mut m = quad.clone();
            f(&mut m);
            check_diff(quad.clone(), m, label);
        }
        // Same DisplayList pointer fast path respects animated area threshold.
        let dl = DisplayList {
            cmds: vec![rect],
            ..Default::default()
        };
        assert_eq!(diff_damage(Some(&dl), Some(&dl), view, &[]), Some(vec![]));
        assert!(diff_damage(Some(&dl), Some(&dl), view, &[view]).is_none());
        // Collapse > 64 small disjoint diffs without crossing 60% threshold.
        let mut prev = DisplayList::default();
        let mut next = DisplayList::default();
        for i in 0..70 {
            let x = (i % 10) as f32 * 20.;
            let y = (i / 10) as f32 * 20.;
            prev.fill(r(x, y, 5., 5.), WHITE, Corners::default());
            next.fill(r(x, y, 5., 5.), BLACK, Corners::default());
        }
        let got = diff_damage(Some(&prev), Some(&next), view, &[]);
        assert_eq!(got, Some(vec![r(0., 0., 186., 126.)]));
    }
}
