use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

thread_local! {
    static COUNT: Cell<Option<usize>> = const { Cell::new(None) };
}

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let _ = COUNT.try_with(|c| {
            if let Some(n) = c.get() {
                c.set(Some(n + 1));
            }
        });
        System.alloc(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        let _ = COUNT.try_with(|c| {
            if let Some(n) = c.get() {
                c.set(Some(n + 1));
            }
        });
        System.realloc(p, l, n)
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

fn count_allocs(f: impl FnOnce()) -> usize {
    COUNT.with(|c| c.set(Some(0)));
    f();
    COUNT.with(|c| c.replace(None).unwrap())
}

#[test]
fn changed_and_unchanged_row_damage_does_not_allocate() {
    let mut e = caution_term::Emulator::new(80, 24);
    e.render(|_, _| {});
    e.feed(b"hello\x1b[4;5Hworld");
    let mut rows = 0;
    let count = count_allocs(|| {
        e.render(|_, _| rows += 1);
        for _ in 0..100 {
            e.render(|_, _| rows += 1);
        }
    });
    assert_eq!(rows, 2);
    assert_eq!(count, 0);
}

#[test]
fn grid_render_steady_state_does_not_allocate() {
    use caution_term::{grid::Grid, selection::Selection, Emulator};
    let mut e = Emulator::new(80, 24);
    let mut g = Grid::new("#ffffff", "#282c34");
    let sel = Selection::default();

    // Warm up retained row/run buffers.
    e.feed(b"\x1b[1;1Hhello world\x1b[2;1H\x1b[31mred\x1b[0m plain");
    g.render(&mut e, &sel);

    // Unchanged frames must allocate zero times.
    let unchanged = count_allocs(|| {
        for _ in 0..100 {
            g.render(&mut e, &sel);
            assert_eq!(g.changed().len(), 0);
            assert!(!g.cursor_changed());
        }
    });
    assert_eq!(unchanged, 0, "unchanged grid frames allocated");

    // Mutate existing same-sized runs (no capacity growth) and re-render.
    e.feed(b"\x1b[1;1HHELLO WORLD\x1b[2;1H\x1b[32mgrn\x1b[0m PLAIN");
    let changed = count_allocs(|| {
        g.render(&mut e, &sel);
    });
    assert_eq!(g.changed().len(), 2);
    assert_eq!(changed, 0, "same-sized grid frame update allocated");
}

#[cfg(all(feature = "sdk", unix))]
#[test]
fn sdk_unchanged_render_does_not_allocate() {
    use caution::Session;
    use caution_term::{Options, Window, WindowOptions};
    use std::time::{Duration, Instant};

    let root = caution::panel();
    let s = Session::headless(root.clone());
    let w = Window::new(&s, WindowOptions::default());
    root.add(w.node());
    let tab = w.open(Options {
        argv: vec!["/bin/sh".into(), "-c".into(), "printf 'ready\\n'; sleep 10".into()],
        ..Default::default()
    });
    let gid = tab.grid_node().id();
    s.inject(&format!(
        r#"{{"t":"ev","id":{gid},"ev":"grid-size","value":{{"cols":40,"rows":10}},"seq":1}}"#
    ));

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        s.run_pending();
        tab.render();
        let ops = s.take_ops_json();
        if ops.contains("ready") {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for ready");
        std::thread::sleep(Duration::from_millis(10));
    }

    // One more render to settle any remaining output; then unchanged renders must do 0 allocs.
    tab.render();
    let _ = s.take_ops_json();
    let allocs = count_allocs(|| {
        for _ in 0..50 {
            tab.render();
        }
    });
    assert_eq!(allocs, 0, "steady-state SDK render allocated");
    assert_eq!(s.take_ops_json(), "[]");
    s.close();
}
