//! Frame-time harness: the Go benchmarks in caution `terminal/ui/frame_bench_test.go` and
//! `terminal/gfx/damage_test.go`, with the same scenario names and fixtures.
//!
//! ```text
//! cargo bench -p caution-demo --bench frame
//! python3 -I crates/caution-demo/tools/benchcmp.py
//! ```
//!
//! Time comes from criterion (median, `<target>/criterion/<Name>/new/estimates.json`).
//! B/op and allocs/op come from a counting global allocator over a separate loop of the same
//! body (setup excluded, as Go's `b.ResetTimer` + `-benchmem` does). They are written to
//! `<target>/criterion/caution-demo-allocs.json`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use criterion::{black_box, Criterion};

// ---- counting allocator -------------------------------------------------------------------

struct Counting;
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(l.size() as u64, Relaxed);
        System.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(l.size() as u64, Relaxed);
        System.alloc_zeroed(l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        // Go counts a growing append as a fresh allocation of the new size. Do the same.
        ALLOCS.fetch_add(1, Relaxed);
        BYTES.fetch_add(new as u64, Relaxed);
        System.realloc(p, l, new)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

struct AllocStat {
    name: &'static str,
    bytes_per_op: f64,
    allocs_per_op: f64,
}

static STATS: Mutex<Vec<AllocStat>> = Mutex::new(Vec::new());

const ALLOC_ITERS: u64 = 200;

/// Run `body` ALLOC_ITERS times after one warm-up call and record bytes/allocs per op.
fn count_allocs(name: &'static str, mut body: impl FnMut(u64)) {
    body(0);
    let (a0, b0) = (ALLOCS.load(Relaxed), BYTES.load(Relaxed));
    for i in 1..=ALLOC_ITERS {
        body(i);
    }
    let (a1, b1) = (ALLOCS.load(Relaxed), BYTES.load(Relaxed));
    STATS.lock().unwrap().push(AllocStat {
        name,
        bytes_per_op: (b1 - b0) as f64 / ALLOC_ITERS as f64,
        allocs_per_op: (a1 - a0) as f64 / ALLOC_ITERS as f64,
    });
}

// ---- gfx: DiffDamageClean / DiffDamageMoved -----------------------------------------------

mod gfx_benches {
    use super::*;
    use caution_gfx::{self as gfx, diff_damage, new_font, r, Corners, DisplayList, FontOpts, WHITE};

    /// Go `bigList(shift)`.
    fn big_list(shift: f32) -> DisplayList {
        let measure: Arc<gfx::Measure> = Arc::new(|_: &gfx::Font, s: &str| (s.len() as f32 * 7.0, 10.0, 3.0));
        let mut dl = DisplayList::default();
        dl.measure = Some(measure);
        for i in 0..1300 {
            let y = (20 + i * 5) as f32 + shift;
            dl.fill(r(20.0, y, 1100.0, 4.0), WHITE, Corners::default());
            dl.text("row static", 26.0, y - 4.0, new_font(11.0, FontOpts::default()), WHITE);
        }
        dl
    }

    pub fn run(c: &mut Criterion) {
        let view = r(0.0, 0.0, 1180.0, 780.0);
        for (name, shift) in [("DiffDamageClean", 0.0f32), ("DiffDamageMoved", 3.0)] {
            let (prev, next) = (big_list(0.0), big_list(shift));
            c.bench_function(name, |b| b.iter(|| black_box(diff_damage(Some(&prev), Some(&next), view, &[]))));
            count_allocs(name, |_| {
                black_box(diff_damage(Some(&prev), Some(&next), view, &[]));
            });
        }
    }
}

// ---- ui: BuildFrameFull / OneLabel / Clean, LayoutOnly, PaintOnly -------------------------
//
// Go `benchTree(260)`: a ScrollView of 260 HStack rows (fixed 34px), each row holding four
// rounded panels with a 13px label, plus a "Go i" button. Rendered at 1200x800 using the
// real caution-text shaper (Go `realUi`).
mod ui_benches {
    use super::*;
    use caution_gfx::{DisplayList, Font};
    use caution_text::{Registry, Shaper};
    use caution_ui::bench::{bench_tree, layout_only, set_label};
    use caution_ui::{Ui, WidgetId};

    const W: f32 = 1200.0;
    const H: f32 = 800.0;

    /// Go `realUi()`: real `caution-text` shaper at dpr=2.
    fn real_ui() -> Ui {
        let shaper = Mutex::new(Shaper::new(Registry::new()));
        let mut u = Ui::new();
        u.measure = Some(Arc::new(move |f: &Font, s: &str| shaper.lock().unwrap().shape(f, 2.0, s)));
        u
    }

    fn setup(builds: usize) -> (Ui, WidgetId, WidgetId) {
        let mut u = real_ui();
        let (root, label) = bench_tree(&mut u, 260);
        u.root = Some(root);
        for _ in 0..builds {
            u.build_frame(W, H);
        }
        (u, root, label)
    }

    pub fn run(c: &mut Criterion) {
        {
            let (mut u, _, _) = setup(1);
            let mut body = |_: u64| {
                u.invalidate_all();
                black_box(u.build_frame(W, H).cmds.len());
            };
            c.bench_function("BuildFrameFull", |b| b.iter(|| body(0)));
            count_allocs("BuildFrameFull", body);
        }
        {
            let (mut u, _, label) = setup(2);
            let mut s = String::with_capacity(32);
            let mut body = |i: u64| {
                s.clear();
                let _ = write!(s, "tick {i}");
                set_label(&mut u, label, &s);
                black_box(u.build_frame(W, H).cmds.len());
            };
            let mut n = 0u64;
            c.bench_function("BuildFrameOneLabel", |b| {
                b.iter(|| {
                    n += 1;
                    body(n)
                })
            });
            let base = n + 10_000_000;
            count_allocs("BuildFrameOneLabel", |i| body(base + i));
        }
        {
            let (mut u, _, _) = setup(2);
            let mut body = |_: u64| {
                black_box(u.build_frame(W, H).cmds.len());
            };
            c.bench_function("BuildFrameClean", |b| b.iter(|| body(0)));
            count_allocs("BuildFrameClean", body);
        }
        {
            let (mut u, root, _) = setup(1);
            let mut body = |_: u64| {
                layout_only(&mut u, root, W, H);
            };
            c.bench_function("LayoutOnly", |b| b.iter(|| body(0)));
            count_allocs("LayoutOnly", body);
        }
        {
            let (mut u, root, _) = setup(1);
            // Go allocates a fresh DisplayList per op; so do we, to keep B/op comparable.
            let mut body = |_: u64| {
                let mut dl = DisplayList::default();
                u.paint_tree(root, &mut dl, -1);
                black_box(dl.cmds.len());
            };
            c.bench_function("PaintOnly", |b| b.iter(|| body(0)));
            count_allocs("PaintOnly", body);
        }
    }
}

fn target_dir() -> std::path::PathBuf {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(d) => d.into(),
        None => std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"),
    }
}

fn write_allocs() {
    let stats = STATS.lock().unwrap();
    let mut json = String::from("[\n");
    for (i, s) in stats.iter().enumerate() {
        json += &format!(
            "  {{\"name\": \"{}\", \"bytes_per_op\": {:.1}, \"allocs_per_op\": {:.2}}}{}\n",
            s.name,
            s.bytes_per_op,
            s.allocs_per_op,
            if i + 1 < stats.len() { "," } else { "" }
        );
        eprintln!("allocs {:<22} {:>12.1} B/op {:>10.2} allocs/op", s.name, s.bytes_per_op, s.allocs_per_op);
    }
    json += "]\n";
    let dir = target_dir().join("criterion");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("caution-demo-allocs.json");
    if let Err(e) = std::fs::write(&path, json) {
        eprintln!("write {}: {e}", path.display());
    }
}

fn main() {
    let mut c = Criterion::default().configure_from_args();
    ui_benches::run(&mut c);
    gfx_benches::run(&mut c);
    c.final_summary();
    write_allocs();
}
