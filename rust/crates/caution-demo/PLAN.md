# caution-demo: plan

`caution-demo` renders every caution widget Switchboard uses, as **the same node trees**
the Go baselines were captured from, so each Rust PNG can be diffed against its Go twin
pixel for pixel (`tools/pixdiff.py`). Nothing here is "inspired by". A scene is a
line-by-line transliteration of its Go source.

## Binary shape (implemented)

```
cargo run -p caution-demo -- --list
cargo run -p caution-demo -- --scene sb-fx                   # windowed, for eyeballing
cargo run -p caution-demo -- --scene sb-fx --shot out/       # headless 2x PNG -> out/sb-fx.png
cargo run -p caution-demo -- --shot out/                     # all 18 scenes, one child process each
options: -w 1000 -h 700 --settle 1200                        # the goldens defaults
cargo bench -p caution-demo --bench frame --no-default-features  # all 7 Go frame/damage benches (CPU-only, fast build)
python3 -I crates/caution-demo/tools/benchcmp.py                 # Rust vs baseline/BASELINE.md
CAUTION_SHOT_DIR=/tmp/rs-offscreen cargo test -p caution-demo --features gpu --test offscreen_parity -- --nocapture --test-threads=1
```

Shot = `native::Options { shot, settle_ms, w, h, in_window_menu }`, i.e. the offscreen 2x texture
like Go `terminal/run.go` (`w*2 x h*2`, alpha forced to 0xff). Native mode runs the session in-process.

Status: **18/18 bit-exact parity achieved!** All 18 scenes build and run end-to-end via
`caution::native::run` -> `caution-client` -> `caution-proto` -> `caution-ui` -> `caution-text` ->
`caution-gpu::Offscreen` (`caution-demo --shot /tmp/rs-shots`) and diff at **`mean 0.00, max 0`**
(0 differing pixels across all 50.4M pixels) against Go's native Metal baselines. All 7 Go frame
and damage benchmarks beat or match Go on both `B/op` and `allocs/op` (and 6 of 7 beat Go's *min*
ns/op; all 7 beat Go's median ns/op by up to 4.5×).

```
src/main.rs                flags, scene table (18 scenes), shot driver, 18-scene SDK mount test
src/goldens.rs             13 scenes ported 1:1 from caution cmd/goldens/scenes.go (+ themes, squareMetrics)
src/sbscenes.rs            5 scenes ported 1:1 from go/sbscenes/main.go
src/util.rs                base64 + stored-deflate PNG (data: URI fixtures)
benches/frame.rs           criterion + counting allocator; all 7 Go bench names and fixtures (real caution-text + caution-ui)
tests/offscreen_parity.rs  direct caution-ui + caution-text + caution-gpu::Offscreen parity (10 scenes) & damageprobe (--features gpu)
go/sbscenes                the Go side of the sb-* scenes (the reference)
tools/                     pixdiff.py, benchcmp.py, capture-go-baselines.sh
baseline/                  Go reference PNGs and numbers (BASELINE.md)
```

## Scene table (1:1 with the Go baselines)

| scene | Go source | theme / metrics | baseline PNG |
|---|---|---|---|
| controls-midnight | goldens `controlsScene` | Midnight | baseline/goldens/controls-midnight.png |
| controls-light | goldens `controlsScene` | Light | baseline/goldens/controls-light.png |
| table-midnight / -light | goldens `tableScene` | Midnight / Light | baseline/goldens/table-*.png |
| tree-midnight / -light | goldens `treeScene` | Midnight / Light | baseline/goldens/tree-*.png |
| layout-midnight / -light | goldens `layoutScene` | Midnight / Light | baseline/goldens/layout-*.png |
| text-midnight / -light | goldens `textScene` | Midnight / Light | baseline/goldens/text-*.png |
| richtext-midnight | goldens `richTextScene` | Midnight | baseline/goldens/richtext-midnight.png |
| fonts-midnight | goldens `fontsScene` (AddFont data: URI gosmallcaps; embed the same TTF bytes) | Midnight | baseline/goldens/fonts-midnight.png |
| metrics-square | goldens `metricsScene` | Midnight + `squareMetrics` | baseline/goldens/metrics-square.png |
| sb-chrome | go/sbscenes `chromeScene` | Midnight | baseline/sbscenes/sb-chrome.png |
| sb-overlay | go/sbscenes `overlayScene` | Midnight | baseline/sbscenes/sb-overlay.png |
| sb-fx | go/sbscenes `fxScene` | Midnight | baseline/sbscenes/sb-fx.png |
| sb-termgrid | go/sbscenes `termScene` | Midnight | baseline/sbscenes/sb-termgrid.png |
| sb-compact | go/sbscenes `compactScene` | Midnight + `MetricsCompact` | baseline/sbscenes/sb-compact.png |

The goldens scenes also set an app menu (`SetMenu`) and goldens runs `cmd/term -menubar`,
so the in-window menu bar is part of those frames. The Rust shot path must take the same
`-menubar` behaviour for goldens scenes. The sb-* scenes have no menu bar.

The Switchboard demo screenshots (baseline/switchboard/) are the end-to-end target for the
Rust Switchboard (`sb-*` crates), not for this crate. They are live (spinners, elapsed
timers, random demo turns), so compare them against the noise floor in BASELINE.md, not 0.

## Coverage: every `caution.*` identifier Switchboard uses

From `git grep -o -h -E 'caution\.[A-Za-z]+'` in Switchboard 0.38.4 (count = uses):

| identifier (uses) | covered by |
|---|---|
| Node 543, A 400, Panel 337, Label 309, HStack 215, VStack 142 | every scene |
| Button 202 | controls, layout, metrics, sb-chrome, sb-overlay, sb-compact |
| Span 143, RichText 19 | richtext, fonts, sb-compact |
| Glass 70 (+ HoverFill, Tip) | sb-chrome |
| Dialog 47 (CardSize) | metrics-square, sb-overlay |
| Scroll 32 | layout |
| Grid 27, GridCol 31 | layout, sb-chrome, sb-fx |
| Select 27 | controls, layout, metrics, sb-chrome, sb-compact |
| ContextItem 24, MenuItem 16, Menu 5, SelectionItem 3 | Menu/MenuItem: goldens menubar. Context and selection menus only appear after a right-click, which shot mode cannot inject. Covered by caution-ui unit tests, not PNGs (gap) |
| TextField 16, Textarea 14 | controls, layout, metrics, sb-overlay, sb-compact |
| Image 14, FitContain 1 | sb-chrome (data: URI PNG, fixed size and FitContain) |
| FX 12, Shader 8 (+ Node.Effect) | sb-fx (static frags only, so the shot is deterministic) |
| DockPanel 11 | every scene |
| Checkbox 11, Radio 1, Progress 4 | controls, metrics, sb-chrome, sb-overlay, sb-compact |
| Veil 1 | sb-overlay |
| HSplit 1 | layout |
| IconButton 1, IconTrash 1 | sb-chrome, sb-compact |
| Align 3, AlignStart 1, AlignEnd 1 | sb-chrome (HStack start/end), AlignStretch in goldens |
| MetricsCompact 1 | sb-compact |
| TermGrid 1, TermInput 1 | sb-termgrid (runs, attrs, underline styles, wide glyphs, block cursor). TermInput is input only |
| Px 1, Session 10, MountFunc 1, Options 2, ServeOpts 2, ServeListener/ServeClient/ServeTerminal/HostPage 1 | plumbing, exercised by running any scene |
| MeasureText 1, TextOpts 2 | not visual. caution crate unit tests vs Go `measure_test.go` |
| StatusItem 1, StatusSpan 1 | macOS status-bar item, outside the window. Not capturable by shot mode (gap) |
| File 3 | file drop. Not visual (gap) |

Widgets in the goldens that Switchboard does not use (Slider, TabBar, Table + Col*, Tree +
TreeItem) stay in: they are part of the 1:1 mirror and cost nothing.

Known gap: wide CJK glyphs in sb-termgrid render as tofu in Go (no CJK fallback font in the
Go shot). The Rust port must reproduce the same fallback behaviour to match, so don't
"fix" it here.

## Parity check (18/18 bit-exact, `mean 0.00, max 0`)

```
cargo run -p caution-demo -- --shot /tmp/rs-shots
python3 -I crates/caution-demo/tools/pixdiff.py crates/caution-demo/baseline/goldens /tmp/rs-shots -o /tmp/rs-heat
python3 -I crates/caution-demo/tools/pixdiff.py crates/caution-demo/baseline/sbscenes /tmp/rs-shots -o /tmp/rs-heat
```

Pass bar = caution's own goldens bar (hard <= 0.1%, blob <= 6 cells, soft <= 0.5% of 32-px
cells), which Go native vs Go browser meets at 0.00% everywhere (max 1 LSB). Rust end-to-end
`--shot` meets **0.00 / max 0** (bit-exact!) across every single scene:

| scene | mean | max | >tol% | soft% | hard% | blob | verdict |
|---|---:|---:|---:|---:|---:|---:|---|
| controls-light | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| controls-midnight | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| fonts-midnight | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| layout-light | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| layout-midnight | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| metrics-square | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| richtext-midnight | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| table-light | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| table-midnight | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| text-light | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| text-midnight | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| tree-light | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| tree-midnight | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| sb-chrome | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| sb-compact | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| sb-fx | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| sb-overlay | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |
| sb-termgrid | 0.00 | 0 | 0.000 | 0.00 | 0.00 | 0 | ok |

## Frame-time harness (`benches/frame.rs`)

Criterion benches with the Go names and fixtures: BuildFrameFull, BuildFrameOneLabel,
BuildFrameClean, LayoutOnly, PaintOnly (Go `benchTree(260)` at 1200x800, using real
`caution-ui` widgets and `caution-text::Shaper`) and DiffDamageClean/Moved (Go `bigList`,
1300 rows, view 1180x780). A counting global allocator measures B/op and allocs/op over 200
iterations of the same body (setup excluded, like `b.ResetTimer` + `-benchmem`. A realloc
counts as one allocation of the new size, like a growing Go append). `tools/benchcmp.py`
prints Rust vs Go and fails if Rust is slower than Go's min or allocates more. Rule:
Rust <= Go on ns/op, and 0 allocs/op wherever Go has 0. damageprobe is ported in
`tests/offscreen_parity.rs` (`--features gpu`); loopprobe follows once `caution-client`'s
session bridge lands.
