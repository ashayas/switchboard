//! Ports of render/atlas_test.go, faults_test.go, idle_test.go and images_test.go.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use caution_gfx::{self as gfx, hex, new_font, r as rc, rgba, DisplayList, FontOpts, Uniforms};

use super::*;
use crate::gputest;
use crate::images::{DecodedImage, ImageEntry};

const FAKE_MAX_TEXTURE: i32 = 4096;

#[derive(Default)]
struct Counts {
    glyphs: usize,
    blank: usize,
    texels: usize,
    written_rows: i32,
    solid_alphas: Vec<f32>,
}

type R = Renderer<gputest::Device>;

fn new_fake_dev() -> (gputest::Device, Rc<RefCell<Counts>>) {
    let c = Rc::new(RefCell::new(Counts::default()));
    let mut d = gputest::Device::new();
    d.max_texture = FAKE_MAX_TEXTURE;
    let cw = c.clone();
    d.on_write = Some(Box::new(move |_, _, rows| cw.borrow_mut().written_rows += rows));
    let cd = c.clone();
    d.on_draw = Some(Box::new(move |tex, inst, count| {
        let mut c = cd.borrow_mut();
        for i in 0..count {
            if (i + 1) * INSTANCE_FLOATS > inst.len() {
                break;
            }
            let v = &inst[i * INSTANCE_FLOATS..];
            let mode = (v[17] + 0.5) as u32;
            if mode == MODE_SOLID {
                c.solid_alphas.push(v[11]);
            }
            let Some(tex) = tex else { continue };
            if mode != MODE_TEXTURED {
                continue;
            }
            let (x0, y0) = ((v[20] * tex.w as f32) as i32, (v[21] * tex.h as f32) as i32);
            let (x1, y1) = ((v[22] * tex.w as f32) as i32, (v[23] * tex.h as f32) as i32);
            let mut cov = 0u64;
            for y in y0..y1 {
                for x in x0..x1 {
                    cov += tex.pix[((y * tex.w + x) * 4 + 3) as usize] as u64;
                }
            }
            c.glyphs += 1;
            c.texels += ((x1 - x0) * (y1 - y0)) as usize;
            if cov == 0 {
                c.blank += 1;
            }
        }
    }));
    (d, c)
}

fn new_r() -> (R, Rc<RefCell<Counts>>) {
    let (d, c) = new_fake_dev();
    (Renderer::new(d).map_err(|e| e.0).unwrap(), c)
}

fn frame(vw: f32, vh: f32, dw: i32, dh: i32) -> Frame<gputest::Texture> {
    Frame { view_w: vw, view_h: vh, dev_w: dw, dev_h: dh, ..Default::default() }
}

fn bg() -> Color {
    hex("#16181d")
}

fn font(size: f32) -> gfx::Font {
    new_font(size, FontOpts::default())
}

fn text_frame_at(r: &mut R, s: &str, size: f32, x: f32) {
    let mut dl = DisplayList::new();
    dl.text(s, x, 4.0, font(size), gfx::WHITE);
    r.render(&Arc::new(dl), bg(), &frame(1600.0, 600.0, 1600, 600));
}

fn text_frame(r: &mut R, s: &str, size: f32) {
    text_frame_at(r, s, size, 4.0)
}

fn push_img(r: &mut R, src: &str, w: i32, h: i32) {
    r.images.entries.insert(Arc::from(src), ImageEntry::default());
    r.images.done.lock().unwrap().push(DecodedImage { src: Arc::from(src), w, h, pix: vec![0; (w.max(0) * h.max(0) * 4) as usize], err: false });
}

fn uniforms() -> Uniforms {
    Uniforms::new()
}

// --- atlas_test.go ---

#[test]
fn atlas_reset() {
    let (mut r, c) = new_r();
    let mut size = 60.0;
    while size < 260.0 {
        text_frame(&mut r, "abcdefghijklmnop", size);
        size += 2.0;
    }
    let c = c.borrow();
    assert!(c.texels >= 2 * ATLAS_SIZE * ATLAS_SIZE, "drew {} glyph texels, not enough to fill the atlas twice", c.texels);
    assert_eq!(c.blank, 0, "{} of {} glyph quads sampled cleared atlas space", c.blank, c.glyphs);
}

#[test]
fn atlas_rows() {
    let (mut r, c) = new_r();
    text_frame(&mut r, "first line", 14.0);
    let before = c.borrow().written_rows;
    text_frame(&mut r, "QUVWXYZ", 14.0);
    let got = c.borrow().written_rows - before;
    assert!(got > 0 && got <= 40, "uploaded {got} atlas rows for one line of 14px glyphs");
    let (before, drawn) = (c.borrow().written_rows, c.borrow().glyphs);
    text_frame_at(&mut r, "QUVWXYZ", 14.0, 5.0);
    assert_ne!(c.borrow().glyphs, drawn, "the moved text was not redrawn");
    assert_eq!(c.borrow().written_rows - before, 0, "uploaded rows for glyphs already in the atlas");
}

#[test]
fn damage_fill() {
    let (mut r, c) = new_r();
    let bgc = rgba(0.1, 0.1, 0.1, 0.5);
    let fr = frame(400.0, 300.0, 400, 300);
    for x in [10.0, 120.0] {
        let mut dl = DisplayList::new();
        dl.fill(rc(x, 10.0, 50.0, 50.0), rgba(1.0, 0.0, 0.0, 1.0), Corners::default());
        r.render(&Arc::new(dl), bgc, &fr);
    }
    let c = c.borrow();
    assert!(r.frames.damage > 0 && !c.solid_alphas.is_empty(), "the move did not take the damage path: {:?}", r.frames);
    for a in &c.solid_alphas {
        assert_eq!(*a, 1.0, "damage fill alpha");
    }
}

#[test]
fn image_limits() {
    let (mut r, _) = new_r();
    for (w, h) in [(0, 0), (FAKE_MAX_TEXTURE + 1, 1), (1, FAKE_MAX_TEXTURE + 1)] {
        let src = format!("data:{w}x{h}");
        push_img(&mut r, &src, w, h);
        r.images.drain_uploads(&mut r.dev);
        assert_eq!(r.images.entries[src.as_str()].state, ImgState::Error, "{w}x{h}");
    }
}

#[test]
fn tall_layer() {
    let (mut r, _) = new_r();
    let mut dl = DisplayList::new();
    let tall = rc(0.0, 0.0, 200.0, 3.0 * FAKE_MAX_TEXTURE as f32);
    dl.begin_layer(tall);
    dl.fill(tall, gfx::WHITE, Corners::default());
    dl.end_layer("vec4 effect(vec2 uv) { return src(uv); }", uniforms(), false);
    r.render(&Arc::new(dl), bg(), &frame(400.0, 300.0, 800, 600));
}

#[test]
fn oversized_frame() {
    let (mut r, _) = new_r();
    let mut dl = DisplayList::new();
    dl.fill(rc(0.0, 0.0, 10.0, 10.0), gfx::WHITE, Corners::default());
    dl.shader_quad(rc(20.0, 20.0, 10.0, 10.0), "vec4 effect(vec2 uv) { return vec4(fract(u_time)); }", uniforms(), true);
    let dl = Arc::new(dl);
    assert!(r.render(&dl, bg(), &frame(300.0, 100.0, 600, 200)).painted, "the fitting frame did not paint");
    let res = r.render(&dl, bg(), &frame(3000.0, 100.0, 6000, 200));
    assert!(!res.painted && res.oversized, "frame larger than the texture limit: {res:?}");
}

// --- faults_test.go ---

fn fault_frames(r: &mut R) {
    push_img(r, "img", 8, 8);
    let scene = |label: &str, x: f32| {
        let mut dl = DisplayList::new();
        dl.shadow(rc(x, 10.0, 60.0, 30.0), rgba(0.0, 0.0, 0.0, 0.5), 6.0, gfx::corner_radius(4.0), 0.0, 2.0);
        dl.fill(rc(x, 10.0, 60.0, 30.0), gfx::WHITE, gfx::corner_radius(4.0));
        dl.text(label, 12.0, 50.0, font(13.0), gfx::WHITE);
        dl.image(rc(120.0, 10.0, 20.0, 20.0), "img", gfx::Fit::Cover, Corners::default());
        dl.begin_layer(rc(10.0, 70.0, 80.0, 40.0));
        dl.fill(rc(10.0, 70.0, 80.0, 40.0), rgba(0.2, 0.4, 0.8, 1.0), Corners::default());
        dl.end_layer("vec4 effect(vec2 uv) { return src(uv) * fract(u_time); }", Uniforms::new(), true);
        dl.shader_quad(rc(100.0, 70.0, 40.0, 40.0), "vec4 effect(vec2 uv) { return vec4(uv, 0.0, 1.0); }", Uniforms::new(), false);
        Arc::new(dl)
    };
    let mut fr = frame(200.0, 120.0, 400, 240);
    for (i, x) in [10.0, 10.0, 14.0].into_iter().enumerate() {
        fr.time = i as f32;
        fr.skip_unpainted = i > 0;
        r.render(&scene("frame", x), bg(), &fr);
        r.dev.present();
    }
    r.render(&scene("frame changed", 14.0), bg(), &fr);
    r.dev.present();
    fr.time = 5.0;
    r.render_partial(bg(), &fr);
    r.dev.present();
    let Ok(shot) = r.dev.new_texture(400, 240, Filter::Linear) else { return };
    fr.target = Some(shot.clone());
    r.render(&scene("shot", 14.0), bg(), &fr);
    let _ = r.dev.read_pixels(&shot);
}

#[test]
fn device_loss() {
    let (mut r, _) = new_r();
    fault_frames(&mut r);
    let calls = r.dev.calls;
    for k in 1..=calls {
        let (mut d, _) = new_fake_dev();
        d.lose_at_call = k;
        let Ok(mut r) = Renderer::new(d) else { continue };
        fault_frames(&mut r);
        assert!(r.dev.lost(), "loss at call {k} of {calls} never happened");
    }
}

#[test]
fn pipeline_failure() {
    let (mut d, _) = new_fake_dev();
    d.fail_pipelines_after = 1;
    let mut r = Renderer::new(d).map_err(|e| e.0).unwrap();
    fault_frames(&mut r);

    let mut broken = gputest::Device::new();
    broken.max_texture = FAKE_MAX_TEXTURE;
    broken.lose_at_call = 1;
    assert!(Renderer::new(broken).is_err(), "New succeeded without its pipeline");
}

#[test]
fn lost_device() {
    let (mut r, _) = new_r();
    let mut dl = DisplayList::new();
    dl.shader_quad(rc(0.0, 0.0, 10.0, 10.0), "vec4 effect(vec2 uv) { return vec4(fract(u_time)); }", uniforms(), true);
    let dl = Arc::new(dl);
    let fr = frame(100.0, 100.0, 200, 200);
    r.render(&dl, bg(), &fr);
    r.dev.lose_at_call = r.dev.calls + 1;
    r.dev.present();
    let res = r.render(&dl, bg(), &fr);
    assert!(res.stopped && !res.painted, "frame on a lost device: {res:?}");
    assert!(!r.render_partial(bg(), &fr), "replayed animation on a lost device");
}

fn image_frame(d: gputest::Device) -> (R, FrameResult) {
    let mut r = Renderer::new(d).map_err(|e| e.0).unwrap();
    push_img(&mut r, "img", 8, 8);
    let mut dl = DisplayList::new();
    dl.image(rc(10.0, 10.0, 20.0, 20.0), "img", gfx::Fit::Cover, Corners::default());
    let res = r.render(&Arc::new(dl), bg(), &frame(100.0, 100.0, 200, 200));
    (r, res)
}

#[test]
fn image_alloc_fails() {
    for name in ["texture", "upload"] {
        let (mut d, _) = new_fake_dev();
        let is8: gputest::SizePred = Box::new(|w, h| w == 8 && h == 8);
        if name == "texture" {
            d.fail_texture = Some(is8);
        } else {
            d.fail_write = Some(is8);
        }
        let (mut r, res) = image_frame(d);
        assert!(!res.stopped && res.painted, "{name} failure stopped drawing: {res:?}");
        let mut next = DisplayList::new();
        next.fill(rc(0.0, 0.0, 10.0, 10.0), gfx::WHITE, Corners::default());
        let res = r.render(&Arc::new(next), bg(), &frame(100.0, 100.0, 200, 200));
        assert!(!res.stopped && res.painted, "{name} failure stopped the next frame: {res:?}");
        assert_eq!(r.images.entries["img"].state, ImgState::Error, "{name}");
    }
}

#[test]
fn scene_alloc_fails() {
    let (mut d, _) = new_fake_dev();
    d.fail_texture = Some(Box::new(|w, h| w == 200 && h == 200));
    let (mut r, res) = image_frame(d);
    assert!(res.stopped, "frame with no scene texture: {res:?}");
    let res = r.render(&Arc::new(DisplayList::new()), bg(), &frame(50.0, 50.0, 100, 100));
    assert!(res.stopped, "drawing resumed after the scene failed: {res:?}");
}

#[test]
fn layer_alloc_fails() {
    let (mut d, _) = new_fake_dev();
    d.fail_texture = Some(Box::new(|w, h| w == 80 && h == 40));
    let mut r = Renderer::new(d).map_err(|e| e.0).unwrap();
    let mut dl = DisplayList::new();
    dl.begin_layer(rc(0.0, 0.0, 80.0, 40.0));
    dl.fill(rc(0.0, 0.0, 80.0, 40.0), gfx::WHITE, Corners::default());
    dl.end_layer("vec4 effect(vec2 uv) { return src(uv); }", uniforms(), false);
    let dl = Arc::new(dl);
    let fr = frame(100.0, 100.0, 100, 100);
    r.render(&dl, bg(), &fr);
    let res = r.render(&dl, bg(), &fr);
    assert!(res.stopped, "drawing continued after a layer failed: {res:?}");
}

#[test]
fn empty_frame() {
    let (mut r, _) = new_r();
    let mut dl = DisplayList::new();
    dl.fill(rc(0.0, 0.0, 10.0, 10.0), gfx::WHITE, Corners::default());
    let dl = Arc::new(dl);
    for fr in [frame(0.0, 0.0, 0, 0), frame(100.0, 100.0, 0, 0), frame(0.0, 0.0, 100, 100)] {
        let res = r.render(&dl, bg(), &fr);
        assert!(!res.painted && !res.stopped && res.empty, "frame {fr:?}: {res:?}");
    }
}

#[test]
fn stopped_drops_images() {
    let (mut r, _) = new_r();
    r.dev.lose_at_call = r.dev.calls;
    push_img(&mut r, "img", 8, 8);
    r.render(&Arc::new(DisplayList::new()), bg(), &frame(100.0, 100.0, 100, 100));
    let n = r.images.done.lock().unwrap().len();
    assert_eq!(n, 0, "decoded images still queued after drawing stopped");
}

#[test]
fn atlas_fails() {
    let (mut d, _) = new_fake_dev();
    d.fail_texture = Some(Box::new(|_, _| true));
    match Renderer::new(d) {
        Ok(_) => panic!("New succeeded without an atlas"),
        Err((_, d)) => assert_eq!(d.pipelines(), 0, "pipelines left after New failed"),
    }
}

// --- idle_test.go ---

#[test]
fn animation_is_invisible() {
    let view = rc(0.0, 0.0, 400.0, 300.0);
    let layered = |y: f32, with_text: bool| {
        let mut dl = DisplayList::new();
        dl.begin_layer(rc(20.0, y, 100.0, 100.0));
        if with_text {
            dl.text("x", 24.0, y + 4.0, gfx::Font::default(), gfx::WHITE);
        }
        dl.end_layer("frag", Uniforms::new(), true);
        dl
    };
    let mut stat = DisplayList::new();
    stat.fill(rc(0.0, 0.0, 50.0, 50.0), gfx::WHITE, Corners::default());
    let cases: Vec<(&str, Option<DisplayList>, bool)> = vec![
        ("nothing retained", None, false),
        ("animation on screen", Some(layered(20.0, true)), false),
        ("animation scrolled out of view", Some(layered(900.0, true)), true),
        ("no animation at all", Some(stat), false),
    ];
    let (mut rr, _) = new_r();
    for (name, dl, want) in cases {
        rr.plan = dl.as_ref().map(|d| gfx::plan_damage(d, view)).unwrap_or_default();
        rr.retained = dl.map(Arc::new);
        assert_eq!(rr.animation_is_invisible(), want, "{name} (rects={})", rr.plan.rects.len());
    }
    let mut geom = layered(900.0, false);
    geom.geom_animation = true;
    rr.plan = gfx::plan_damage(&geom, view);
    rr.retained = Some(Arc::new(geom));
    assert!(!rr.animation_is_invisible(), "a frame with geometric animation mid-flight must not be skipped");
}

#[test]
fn layer_recache() {
    let (mut rr, _) = new_r();
    let t1 = rr.dev.new_texture(10, 10, Filter::Linear).unwrap();
    let t2 = rr.dev.new_texture(10, 10, Filter::Linear).unwrap();
    let target = |t: &gputest::Texture| Target {
        tex: t.clone(),
        view: View::default(),
        dev_w: 10,
        dev_h: 10,
        pooled: Some(PooledLayer { tex: t.clone(), key: (10, 10), bytes: 400, released: 0 }),
    };
    rr.cache_layer(3, target(&t1));
    rr.cache_layer(3, target(&t2));
    assert!(rr.layer_cache[&3].tex == t2, "the newer texture isn't the cached one");
    let pool = &rr.layer_pool[&(10, 10)];
    assert!(pool.len() == 1 && pool[0].tex == t1 && rr.pool_bytes == 400, "want the replaced texture back in the pool");
}

// --- images_test.go ---

fn png(side: u32) -> Vec<u8> {
    let img = image::RgbaImage::new(side, side);
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

#[test]
fn image_eviction() {
    // 4 MB and 16 MB textures, the cap is 64 MB
    let (small, big) = (Arc::new(png(1024)), Arc::new(png(2048)));
    let files: Vec<(&str, Arc<Vec<u8>>)> = vec![
        ("small", small),
        ("c", big.clone()),
        ("a", big.clone()),
        ("e", big.clone()),
        ("b", big.clone()),
        ("d", big.clone()),
        ("onscreen", big.clone()),
        ("shownpreload", big.clone()),
        ("preload", big),
    ];
    let (mut dev, _) = new_fake_dev();
    let mut s: ImageStore<gputest::Texture> = ImageStore::new();
    let map: std::collections::HashMap<String, Arc<Vec<u8>>> = files.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    s.fetch = Some(Arc::new(move |src: &str| Ok(map[src].to_vec())));
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let tx = std::sync::Mutex::new(tx);
    s.on_load = Some(Arc::new(move || {
        let _ = tx.lock().unwrap().send(());
    }));
    for (src, _) in &files {
        if src.ends_with("preload") {
            s.preload(src);
        } else {
            s.ready(src);
        }
    }
    for _ in &files {
        rx.recv().unwrap();
    }
    s.drain_uploads(&mut dev);

    let mut live: Vec<&str> = vec!["onscreen", "shownpreload", "small", "c", "a", "e", "b", "d"];
    for src in ["shownpreload", "small", "c", "a", "e"] {
        s.sweep(&mut dev, live.iter().copied());
        live.retain(|x| *x != src);
    }
    s.sweep(&mut dev, live.iter().copied());
    assert!(s.len() == files.len() && dev.textures() == files.len() as i32, "52 MB off screen: kept {:?} with {} textures", s.keys(), dev.textures());

    live.retain(|x| *x != "b" && *x != "d");
    s.sweep(&mut dev, live.iter().copied());
    let want = ["a", "b", "d", "e", "onscreen", "preload", "shownpreload"];
    assert_eq!(s.keys(), want, "84 MB off screen");
    assert_eq!(dev.textures(), want.len() as i32);
}

#[test]
fn premultiply_matches_go() {
    let mut p = [255, 128, 0, 128, 10, 20, 30, 0, 1, 2, 3, 255];
    crate::images::premultiply(&mut p);
    // color.NRGBA{255,128,0,128}.RGBA() >> 8 == {128, 64, 0, 128}
    assert_eq!(p, [128, 64, 0, 128, 0, 0, 0, 0, 1, 2, 3, 255]);
}

#[test]
fn fit_image_modes() {
    let b = rc(0.0, 0.0, 100.0, 50.0);
    let (q, ..) = fit_image(b, 10, 10, gfx::Fit::Contain);
    assert_eq!(q, rc(25.0, 0.0, 50.0, 50.0));
    let (q, u0, v0, u1, v1) = fit_image(b, 10, 10, gfx::Fit::Cover);
    assert_eq!((q, u0, v0, u1, v1), (b, 0.0, 0.25, 1.0, 0.75));
}

// partial repaint must scissor to the damaged rect and keep the rest of the scene
#[test]
fn damage_is_scissored() {
    let (mut r, _) = new_r();
    let fr = frame(400.0, 300.0, 800, 600);
    let mut dl = DisplayList::new();
    dl.fill(rc(10.0, 10.0, 50.0, 50.0), gfx::WHITE, Corners::default());
    dl.fill(rc(200.0, 10.0, 50.0, 50.0), gfx::WHITE, Corners::default());
    assert!(r.render(&Arc::new(dl), bg(), &fr).full);
    let mut dl = DisplayList::new();
    dl.fill(rc(10.0, 10.0, 50.0, 50.0), gfx::WHITE, Corners::default());
    dl.fill(rc(200.0, 12.0, 50.0, 50.0), gfx::WHITE, Corners::default());
    let res = r.render(&Arc::new(dl), bg(), &fr);
    assert!(res.painted && !res.full && res.rects >= 1, "{res:?}");
    assert_eq!(r.frames, FrameCounts { full: 1, damage: 1, partial: 0 });
    // an identical list paints nothing when the target didn't change
    let mut dl = DisplayList::new();
    dl.fill(rc(10.0, 10.0, 50.0, 50.0), gfx::WHITE, Corners::default());
    dl.fill(rc(200.0, 12.0, 50.0, 50.0), gfx::WHITE, Corners::default());
    let fr2 = Frame { skip_unpainted: true, ..fr };
    assert_eq!(r.render(&Arc::new(dl), bg(), &fr2), FrameResult::default());
}

#[test]
fn user_program_lru_eviction() {
    let (mut r, _) = new_r();
    let fr = frame(100.0, 100.0, 100, 100);
    for i in 0..(MAX_USER_PROGS + 10) {
        let mut dl = DisplayList::new();
        dl.shader_quad(rc(0.0, 0.0, 10.0, 10.0), format!("vec4 effect(vec2 uv) {{ return vec4({i}.0); }}"), uniforms(), false);
        r.render(&Arc::new(dl), bg(), &fr);
    }
    let (_, _, progs) = r.pool_sizes();
    assert_eq!(progs, MAX_USER_PROGS, "user_progs must be capped at {MAX_USER_PROGS}");
    // 1 uber pipeline + MAX_USER_PROGS user pipelines
    assert_eq!(r.dev.pipelines(), (1 + MAX_USER_PROGS) as i32);
}

#[test]
fn layer_pool_idle_trim_and_animation_every() {
    let (mut r, _) = new_r();
    let fr = frame(100.0, 100.0, 100, 100);
    let mut dl = DisplayList::new();
    dl.begin_layer(rc(0.0, 0.0, 40.0, 40.0));
    dl.fill(rc(0.0, 0.0, 40.0, 40.0), gfx::WHITE, Corners::default());
    dl.end_layer(PASSTHROUGH_FRAG, uniforms(), false);
    r.render(&Arc::new(dl), bg(), &fr);

    // Flush cache onto pool on next frame without the layer
    let empty = Arc::new(DisplayList::new());
    r.render(&empty, bg(), &fr);
    assert_eq!(r.pool_sizes().0, 1, "layer moved to idle pool");

    // Advance past LAYER_IDLE_FRAMES so trim_layer_pool frees it
    for _ in 0..=LAYER_IDLE_FRAMES {
        r.render(&empty, bg(), &fr);
    }
    assert_eq!(r.pool_sizes().0, 0, "idle layer not trimmed after {LAYER_IDLE_FRAMES} frames");
    assert_eq!(r.pool_sizes().1, 0, "pool bytes should be 0 after trim");

    // Verify animation_every reflects FPS cap on animated ShaderQuad
    let mut anim = DisplayList::new();
    anim.shader_quad(rc(0.0, 0.0, 10.0, 10.0), "vec4 effect(vec2 uv) { return vec4(fract(u_time)); }", uniforms(), true);
    anim.cmds[0].fps = 16.0;
    r.render(&Arc::new(anim), bg(), &fr);
    assert_eq!(r.animation_every(), Duration::from_micros(62_500));
}
