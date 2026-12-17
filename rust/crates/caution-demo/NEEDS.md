# caution-demo needs

## Resolved on master (18/18 end-to-end bit-exact!)
- `caution` SDK bodies, `caution::native::run` -> `caution-client::run_conn` (with in-process `local_fetch` for `/fonts/<sha256>` + `http::serve_default`), headless 2× opaque-alpha `--shot` mode, `in_window_menu` on `native::Options`, and `build_frame` event flushing (`visible-range`, `grid-size`, `height`) all landed (`21ddf3e`, `890fce1`).
- `caution-ui/src/extras.rs` (`Select`, `ImageView`, `ShaderPane`), `caution-proto` (`CautionWidgets` + `UiSession` for all 27 widgets), `caution-text`, `caution-gpu::Offscreen`, and `caution-gfx` 256B `Cmd` shrink (`1700a6f`) all landed.
- **All 18 of 18 scenes (13 Go goldens + 5 `sb-*` Switchboard scenes = 50.4M pixels at 2000×1400) render end-to-end via `caution-demo --shot /tmp/rs-shots` and match Go's Metal baselines bit-for-bit (`mean 0.00, max 0`, 0 differing pixels everywhere)!**

## Non-blocking follow-ups

1. **`caution-ui` (perf, non-blocking):** re-export `caution_text::{Run, Placed}` directly instead of the local `caution_ui::run::{Run, Placed}` stand-in (and wire `testutil::real_ui()` to `caution_text::Shaper`). Removes the per-miss run-conversion allocation in `Ui::measure`.
