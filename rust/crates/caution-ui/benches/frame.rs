//! Port of frame_bench_test.go benchmarks (names match the Go baselines).
use caution_gfx::DisplayList;
use caution_ui::bench::*;
use caution_ui::Ui;
use criterion::{criterion_group, criterion_main, Criterion};

fn ui() -> Ui {
    caution_ui::testutil::real_ui()
}

fn benches(c: &mut Criterion) {
    c.bench_function("BuildFrameFull", |b| {
        let mut u = ui();
        let (root, _) = bench_tree(&mut u, 260);
        u.root = Some(root);
        u.build_frame(1200.0, 800.0);
        b.iter(|| {
            u.invalidate_all();
            u.build_frame(1200.0, 800.0);
        })
    });
    c.bench_function("BuildFrameOneLabel", |b| {
        let mut u = ui();
        let (root, label) = bench_tree(&mut u, 260);
        u.root = Some(root);
        u.build_frame(1200.0, 800.0);
        u.build_frame(1200.0, 800.0);
        let mut i = 0u64;
        let mut s = String::new();
        b.iter(|| {
            use std::fmt::Write;
            s.clear();
            let _ = write!(s, "tick {i}");
            i += 1;
            set_label(&mut u, label, &s);
            u.build_frame(1200.0, 800.0);
        })
    });
    c.bench_function("BuildFrameClean", |b| {
        let mut u = ui();
        let (root, _) = bench_tree(&mut u, 260);
        u.root = Some(root);
        u.build_frame(1200.0, 800.0);
        u.build_frame(1200.0, 800.0);
        b.iter(|| {
            u.build_frame(1200.0, 800.0);
        })
    });
    c.bench_function("LayoutOnly", |b| {
        let mut u = ui();
        let (root, _) = bench_tree(&mut u, 260);
        u.root = Some(root);
        u.build_frame(1200.0, 800.0);
        b.iter(|| layout_only(&mut u, root, 1200.0, 800.0))
    });
    c.bench_function("PaintOnly", |b| {
        let mut u = ui();
        let (root, _) = bench_tree(&mut u, 260);
        u.root = Some(root);
        u.build_frame(1200.0, 800.0);
        let mut dl = DisplayList::default();
        b.iter(|| paint_only(&mut u, root, &mut dl))
    });
}

criterion_group!(frame, benches);
criterion_main!(frame);
