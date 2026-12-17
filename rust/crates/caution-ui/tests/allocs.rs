//! Allocation budget per frame (Go: BuildFrameClean 3 allocs/op, LayoutOnly 521).
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use caution_ui::bench::*;

struct Counting;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        System.realloc(p, l, n)
    }
}
#[global_allocator]
static A: Counting = Counting;

fn measure(f: impl FnOnce()) -> usize {
    let before = ALLOCS.load(Ordering::Relaxed);
    f();
    ALLOCS.load(Ordering::Relaxed) - before
}

#[test]
fn frame_allocs() {
    let mut u = caution_ui::testutil::real_ui();
    let (root, _) = bench_tree(&mut u, 260);
    u.root = Some(root);
    u.build_frame(1200.0, 800.0);
    u.build_frame(1200.0, 800.0);
    u.build_frame(1200.0, 800.0);
    let clean = measure(|| {
        u.build_frame(1200.0, 800.0);
    });
    let layout = measure(|| layout_only(&mut u, root, 1200.0, 800.0));
    let full = measure(|| {
        u.invalidate_all();
        u.build_frame(1200.0, 800.0);
    });
    let mut dl = caution_gfx::DisplayList::default();
    paint_only(&mut u, root, &mut dl);
    let paint = measure(|| paint_only(&mut u, root, &mut dl));
    eprintln!("paint-only allocs {paint} cmds {}", dl.cmds.len());
    eprintln!("allocs: clean={clean} layout={layout} full={full}");
    assert!(clean <= 3, "BuildFrameClean allocated {clean} times (Go: 3)");
    assert!(layout <= 521, "LayoutOnly allocated {layout} times (Go: 521)");
    assert!(full <= 525, "BuildFrameFull allocated {full} times (Go: 525)");
}
