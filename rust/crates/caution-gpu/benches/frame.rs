//! Frame time on a representative display list: the same widget grid as Go's
//! ui/frame_bench_test.go (rows of 4 rounded panels with 13px labels plus a button), as the
//! visible part of a 1200x800 window at 2x. Each iteration renders, submits and waits for the GPU.
use std::sync::{Arc, Mutex};

use caution_gfx::{self as gfx, corner_radius, hex, new_font, r, Corners, DisplayList, FontOpts, RectOpts};
use caution_gpu::{Device, Frame, Renderer, WgpuDevice};
use caution_text::{Registry, Shaper};
use criterion::{criterion_group, criterion_main, Criterion};

const W: f32 = 1200.0;
const H: f32 = 800.0;

fn bench_list(measure: Arc<gfx::Measure>, tick: Option<usize>) -> DisplayList {
    let mut dl = DisplayList::new();
    dl.measure = Some(measure);
    dl.fill(r(0.0, 0.0, W, H), hex("#16181d"), Corners::default());
    dl.push_clip(r(0.0, 0.0, W, H));
    let font = new_font(13.0, FontOpts::default());
    let panel = hex("#1f2228");
    let mut y = 8.0;
    let mut i = 0;
    while y < H {
        let cell_w = (W - 16.0 - 90.0) / 4.0;
        for j in 0..4 {
            let x = 8.0 + j as f32 * cell_w;
            dl.fill(r(x, y, cell_w - 6.0, 30.0), panel, corner_radius(6.0));
            let label = match (tick, i, j) {
                (Some(t), 0, 0) => format!("tick {t}"),
                _ => format!("row {i} cell {j}"),
            };
            dl.text(label, x + 8.0, y + 8.0, font.clone(), hex("#d8dbe2"));
        }
        let bx = W - 8.0 - 84.0;
        dl.shadow(r(bx, y + 2.0, 80.0, 26.0), gfx::rgba(0.0, 0.0, 0.0, 0.3), 4.0, corner_radius(6.0), 0.0, 1.0);
        dl.rect(r(bx, y + 2.0, 80.0, 26.0), hex("#2b3040"), RectOpts { radius: corner_radius(6.0), border_width: 1.0, border_color: Some(hex("#3a4152")) });
        dl.text(format!("Go {i}"), bx + 24.0, y + 8.0, font.clone(), gfx::WHITE);
        y += 34.0;
        i += 1;
    }
    dl.pop_clip();
    dl
}

fn bench(c: &mut Criterion) {
    let dev = match WgpuDevice::headless_blocking(Default::default()) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("no GPU adapter, skipping: {e}");
            return;
        }
    };
    let fonts = Registry::new();
    let shaper = Arc::new(Mutex::new(Shaper::new(fonts.clone())));
    let measure: Arc<gfx::Measure> = Arc::new(move |f, s| shaper.lock().unwrap().measure(f, 2.0, s));
    let mut r = Renderer::with_fonts(dev, fonts).map_err(|e| e.0).unwrap();
    let target = r.device_mut().new_texture((W * 2.0) as i32, (H * 2.0) as i32, caution_gpu::Filter::Nearest).unwrap();
    let fr = Frame { view_w: W, view_h: H, dev_w: (W * 2.0) as i32, dev_h: (H * 2.0) as i32, target: Some(target), time: 1.0, skip_unpainted: true };
    let base = Arc::new(bench_list(measure.clone(), None));
    let submit = |r: &mut Renderer<WgpuDevice>| {
        r.present();
        let _ = r.device().device.poll(wgpu::PollType::wait_indefinitely());
    };
    // warm the atlas and shader caches
    r.render(&base, hex("#16181d"), &fr);
    submit(&mut r);

    let bgs = [hex("#16181d"), hex("#16181e")];
    let mut n = 0usize;
    c.bench_function("frame_full", |b| {
        b.iter(|| {
            n += 1;
            let res = r.render(&base, bgs[n % 2], &fr); // a background change forces a full repaint
            assert!(res.full);
            submit(&mut r);
        })
    });
    let lists: Vec<Arc<DisplayList>> = (0..2).map(|t| Arc::new(bench_list(measure.clone(), Some(t)))).collect();
    r.render(&lists[0], bgs[0], &fr);
    submit(&mut r);
    n = 0;
    c.bench_function("frame_one_label", |b| {
        b.iter(|| {
            n += 1;
            let res = r.render(&lists[n % 2], bgs[0], &fr);
            assert!(res.painted && !res.full, "expected damage repaint, got {res:?}");
            submit(&mut r);
        })
    });
    c.bench_function("frame_clean", |b| {
        b.iter(|| {
            let res = r.render(&lists[n % 2], bgs[0], &fr);
            assert!(!res.painted);
            submit(&mut r);
        })
    });
    let s = r.stats;
    eprintln!("last frame stats: {s:?}");
}

criterion_group!(benches, bench);
criterion_main!(benches);
