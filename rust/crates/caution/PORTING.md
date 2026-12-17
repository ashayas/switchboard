# caution → Rust porting brief (read this first)

Goal: a Rust port of `github.com/nullentropy/caution v1.9.3` (and `cterm v0.3.6`) that
looks identical and is at least as fast, so Switchboard can be rewritten in Rust.

## Sources (read-only — never modify)
- caution: `$(go env GOMODCACHE)/github.com/nullentropy/caution@v1.9.3`  (MIT)
- cterm:   `$(go env GOMODCACHE)/github.com/nullentropy/cterm@v0.3.6`     (MIT)
- Switchboard (the consumer): `go/` — read only reference implementation.
  Its usage: `cd go && git grep -n 'caution\.'`

## Architecture (same as Go — keep it)
caution is server-driven. The SDK (`caution` crate) builds a retained Node tree and emits
JSON `mount` / `patch` ops (insert/set/move/remove/rows/cmd) defined in `wire`. A "terminal"
(client) inflates ops into a client-side widget tree (`ui`), which owns layout, hit-testing,
focus, text editing, scrolling, animation, and paints a `gfx::DisplayList`. The renderer
diffs against the retained frame and repaints only damaged rects. Native mode runs the
terminal in-process (no socket); `-addr` mode serves the browser terminal over WebSocket.
Keep the JSON wire format byte-compatible with Go, so the Go WASM terminal and the Rust one are interchangeable.

## Crate ↔ Go package map (ownership)
| crate | Go source | owner |
|---|---|---|
| caution-wire | wire/ | wire+gfx worker |
| caution-gfx | terminal/gfx | wire+gfx worker |
| caution-text | terminal/text | text worker |
| caution-gpu | terminal/render, terminal/gpu/* (incl. gputest) | gpu worker |
| caution-ui | terminal/ui | ui-core worker (owns lib.rs, widget/tree/layout), ui-text, ui-overlay workers own their files |
| caution-proto | terminal/proto | proto worker |
| caution-client | terminal/ (root: run, frameloop, pacer, input, platform_*, audio, menus, titlebar, occlusion…) | client worker |
| caution | root package (node.go, session.go, ops, measure, menu, status, assets, filedrop, termgrid, client.go/Serve), native/ | sdk worker (also owns API.md) |
| caution-web | web/, embedded/, cmd/termwasm | web worker |
| caution-term | cterm/term | cterm worker |
| caution-demo | cmd/demo, cmd/goldens, bench + parity tooling | parity worker |

Only edit files in crates you own. Need something from another crate? Write the request into
`crates/<your-crate>/NEEDS.md` and tell the lead in your final message; do not edit their code.

## Stack (pin these versions; don't introduce alternatives without reason)
wgpu 31, naga 31 (glsl-in for user FX shaders), winit 0.30 (stable), rustybuzz 0.20 + swash 0.2
(rasterisation) + ttf-parser 0.25 + fontdb 0.24, unicode-segmentation, serde/serde_json 1,
tungstenite 0.30 (or tokio-tungstenite 0.30), cpal 0.18, image 0.25, objc2 0.6 family for macOS-only
bits. Backends: Metal (macOS), Vulkan (Linux), DX12 with WARP fallback (Windows), WebGL2 (wasm).

## Performance rules (hot paths)
- Retained tree; damage tracking as in gfx/damage.go; repaint only damaged rects (scissor).
- One instanced draw per batch with the SDF uber-shader (render/shaders.go → WGSL, keep math identical).
- Glyph atlas with LRU like text/atlas.go; no per-frame heap allocation in layout/paint/render
  (reuse Vec buffers; `clear()` not `Vec::new()`); no per-frame HashMap churn.
- Idle = zero frames. Animated shaders only tick while visible.

## Fidelity rules
- Port semantics 1:1: same constants, theme colours, metrics, easing curves, timings.
  When unsure, copy the Go behaviour, not a "better" one.
- Port Go tests alongside code (`*_test.go` → `#[cfg(test)]` or `tests/`). They are the spec.

## Mechanics (integration rules from SB-PLAN.md, binding)
- Workspace: `rust/` (monorepo Cargo workspace).
- Each worker uses its own worktree + branch under `.agent-grid/worktrees/caution-<area>`
  (branch `caution-<area>`). Work ONLY there; never edit files in the primary checkout.
- Integrate every time your crate builds and its tests pass:
  ```
  git rebase main
  cargo build -p <crate> && cargo test -p <crate>
  git merge --ff-only caution-<area>
  ```
  If the ff-merge fails because master moved, rebase and retry. Retry on `index.lock`. Never force,
  never rewrite master history, never push.
- **Never commit `Cargo.lock`.** Commit only your own paths. Never touch the root Cargo.toml or SB-PLAN.md.
- Build only your crate (`cargo build -p`, `cargo test -p`); prefix full-workspace runs with `agentgrid heavy --`.
  Each worktree has its own target dir, so no CARGO_TARGET_DIR is needed.
- Platform helpers (sys/, platform/ in Switchboard) live in the core lead's `sb-sys` crate. caution must not
  depend on sb-* crates; if you need such a helper, record it in your NEEDS.md and the lead coordinates.
- End each turn with: what's done, what's stubbed, test status, any NEEDS. Never end a turn "waiting":
  background watchers die with the turn.
