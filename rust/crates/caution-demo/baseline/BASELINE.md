# Go baselines for the Rust port

Captured 2026-12-17 from the Go originals. To regenerate everything, run
`crates/caution-demo/tools/capture-go-baselines.sh all` (scratch goes to /tmp/cparity).
To diff, run `python3 -I crates/caution-demo/tools/pixdiff.py <go> <rust> -o <heatdir>`.

## Machine

| | |
|---|---|
| CPU | Apple M2 Pro, 10 cores (6P + 4E), 32 GB |
| GPU | Apple M2 Pro integrated, Metal 3 |
| Display | built-in Liquid Retina XDR 3024x1964, backing scale 2.0 |
| OS | macOS 15.6 (24G84) |
| Go | go1.27.0 darwin/arm64 (go.mod toolchain switch, since the system go is 1.24.3) |
| caution | v1.9.3 (module cache, unmodified. Builds ran from a /tmp copy) |
| Switchboard | 0.38.4 (7657f32), unmodified |
| Load | **load average ~33 during the benches** (the porting swarm was compiling in parallel). Timings are noisy, see below |

## 1. Screenshots

All shots use caution's own headless shot path (`terminal.Options.Shot` → offscreen
`w*2 x h*2` texture, alpha forced opaque). The scale factor is **always 2.0**, independent of the display, so
a 1000x700 logical viewport gives a 2000x1400 PNG.

### Switchboard `-demo` (baseline/switchboard/)

Switchboard has no shot flag. It was built from the unmodified checkout against a /tmp copy of
caution whose `native.Run` also reads `CAUTION_SHOT`, `CAUTION_SETTLE`, `CAUTION_W`, `CAUTION_H`
and `CAUTION_CLICKS`, wired in through an out-of-tree `GOWORK=/tmp/cparity/sbwork/go.work`.
`-overlay` cannot replace files in GOMODCACHE, so this is the next-least-invasive route.
Each run used `HOME=/tmp/cparity/home` and no credentials. Demo mode keeps no state and runs
`true` for the agent CLIs.

| file | logical size | PNG | settle | input |
|---|---|---|---|---|
| demo-1320x860-run1.png | 1320x860 (Switchboard's default window) | 2640x1720 | 4000 ms | none |
| demo-1320x860-run2.png | 1320x860 | 2640x1720 | 4000 ms | none |
| demo-1000x700.png | 1000x700 (goldens size) | 2000x1400 | 4000 ms | none |
| demo-1320x860-open-session.png | 1320x860 | 2640x1720 | 5000 ms | click (200,367) at 3500 ms, which opens fix-login-redirect |

These shots are not deterministic. The demo is live: spinners orbit, "1m 36s" timers tick, and
seeded but timer-driven demo turns change card text. Measured **run-to-run noise floor**
(same binary, same size, three runs, pairwise):

| pair | mean | max | >8 px% | soft% | hard% | blob | verdict |
|---|---|---|---|---|---|---|---|
| run1 vs run2 | 0.16 | 204 | 0.23 | 0.07 | 0.00 | 3 | ok |
| run1 vs run3 | 0.28 | 203 | 0.43 | 0.11 | 0.00 | 5 | ok |
| run2 vs run3 | 0.40 | 202 | 0.58 | 0.18 | 0.00 | 5 | ok |

A Rust Switchboard demo shot should land inside this band (hard 0%, soft ≲ 0.2%). Anything
above it is real drift.

### caution goldens (baseline/goldens/, 13 scenes)

`go run ./cmd/goldens` at 1000x700, settle 1200 ms, `cmd/term -menubar`. The PNGs are the
native (Metal) frames, 2000x1400. caution's own browser-vs-native check
(baseline/goldens.txt):

| scene | soft% | hard% | blob | p50 | p95 | max | verdict |
|---|---|---|---|---|---|---|---|
| all 13 (controls/table/tree/layout/text × midnight/light, richtext-midnight, fonts-midnight, metrics-square) | 0.00 | 0.00 | 0 | 0.0 | 0.0 | 0.0 | ok |

Per-pixel, the browser (WebGL2 via headless Chrome) and native frames differ by at most 1 LSB
(controls-midnight: mean 0.00, max 1). Only native PNGs are committed. The browser
ones are reproducible with the script.

### Switchboard-only widgets (baseline/sbscenes/, 5 scenes)

`go/sbscenes` (in this crate) renders what the goldens skip: Glass+HoverFill, IconButton/IconTrash,
Align start/end, Image (+FitContain, data: URI), Dialog CardSize, Veil, Shader/FX/Effect (static),
TermGrid, MetricsCompact. Each is 1000x700 → 2000x1400, settle 1200 ms. Two independent runs were
**bit-identical** (mean 0, max 0), so these scenes are deterministic.

Note: sb-termgrid's wide glyphs (漢字, ✓) render as tofu in Go. That is the parity target.

## 2. Frame-time benchmarks

`go test -run '^$' -bench . -benchmem -count 10 ./terminal/ui/ ./terminal/gfx/` (GOMAXPROCS 10).
Raw output: bench-go.txt.

| benchmark | median ns/op | min ns/op | max ns/op | B/op | allocs/op |
|---|---|---|---|---|---|
| ui BuildFrameFull | 457,092 | 442,187 | 579,656 | 816,590 | 525 |
| ui BuildFrameOneLabel | 240,217 | 214,357 | 344,728 | 813,730 | 318 |
| ui BuildFrameClean | 290,322 | 101,211 | 416,351 | 802,928 | 3 |
| ui LayoutOnly | 177,260 | 164,962 | 427,706 | 13,632 | 521 |
| ui PaintOnly | 858,349 | 402,785 | 1,396,199 | 2,184,159 | 16 |
| gfx DiffDamageClean | 78,761 | 55,240 | 205,495 | 0 | 0 |
| gfx DiffDamageMoved | 95,955 | 72,432 | 122,553 | 38,753 | 79 |

Because the machine was loaded (load ~33), compare Rust against **min** and re-run both
sides back to back on a quiet machine before calling a result final. B/op and allocs/op do not
depend on load and are the strict targets. The brief's rule is no per-frame heap allocation, so
Rust should beat Go's allocs (Go's BuildFrameClean still does 3 allocs and ~800 KB/op).

## 3. Probes

**damageprobe** (damageprobe-go.txt): all 14 damage steps and 3 animation continuations are
byte-identical to a full repaint. Frames: {Full:2 Damage:13 Partial:0}. Render of a
2601-command frame: **whole frame 1716 µs, one-label damage 141 µs (-92%)**. Totals
{Full:321 Damage:319 Partial:0}.

**loopprobe**
- native (loopprobe-go-native.txt): plain=255 overlay=253, frames={Full:3 Damage:29 Partial:70}, ok (fades complete under an animated composite).
- browser (loopprobe-go-browser.txt): before insert {Frames:24 Damaged:0 Partials:21}, after {Frames:287 Damaged:11 Partials:271}. plain=255 overlay=216, ok.
- leaks (loopprobe-go-leaks.txt): resize storm pooledLayers=0 userPrograms=2; shader mint userPrograms=48 (the compile errors in the log are the deliberately broken shaders); layer burst pooledMB=62.6 → idle 0.0. ok, bounded.
- present (loopprobe-go-present.txt), run **windowed** (`-fullscreen=false`) so it would not take over the
  user's display. The probe assumes it owns the display, so 3 phases are reported FAIL windowed (patch 0 presents, want 15..40;
  animate 0, want 30..75; caret 4 presents over 198 steps, want 1..5, still flagged). idle, hidden, shown (59) and offscreen pass. Treat this as a
  windowed reference only. A fullscreen run needs a free display.
