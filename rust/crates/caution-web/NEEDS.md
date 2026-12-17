# Rust browser terminal integration

The shipping assets use the Go 1.9.3 terminal and are independent of Rust client changes.

- **caution-client / caution-proto**: expose a wasm-safe terminal constructor taking
  canvas, WebSocket URL and callbacks; implement the `WasmTerm` interface in
  `web/host/wasm.ts`. Return it from `wasm/src/lib.rs::start`. Client owns socket,
  reconnect/resume, input, ticking, semantics and file-drop semantics, as in Go.
- **caution-gpu**: expose async canvas renderer creation with wgpu **31**, WebGL2
  backend (`webgl` feature, GL backend and downlevel WebGL2 limits); no winit on wasm.
  Go host currently acquires WebGL2 in hostCallbacks: adapt this ownership when
  integrating wgpu so only the Rust renderer owns the canvas context.
- **caution / SDK worker**: route `/`, `/app.js`, `/term.wasm` through `assets().serve`
  as documented in API.md; handle `/ws` and `/fonts/{hash}` yourself. Go bundle's
  source hash is `bundle_hash()`; advertise that same hash in bundle notifications.

Experimental Rust entry and wasm-bindgen build path are prepared, but `start`
explicitly errors until those APIs land. Do not switch shipping assets yet.
