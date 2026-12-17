# caution (SDK) needs from other crates

## caution-wire
- `to_go_json` is not byte-compatible for floats: serde_json writes `3.0`, `1e21` and
  `1.5e-7`, where Go writes `3`, `1e+21` and `1.5e-7`. The SDK uses its own
  `serde_json::ser::Formatter` (`crates/caution/src/gojson.rs`: `GoFormatter` + `go_float`,
  with tests) and doesn't call `to_go_json`. Suggest that wire adopts the same formatter
  so every crate encodes identically.
- `wire::Type` is `Clone`, not `Copy` (it has `Unknown(String)`), so `Node::node_type()`
  returns an owned clone. Fine as it is; recorded only because API.md said `Copy`.

## caution-proto
- `FontDefaults.fallback` (`crates/caution-proto/src/runtime.rs:103`) uses `#[serde(default)]`
  without handling JSON `null`. Go's `caution` server emits `"fallback": null` when `SetFonts`
  is called with no fallbacks, which causes `serde_json::from_value::<FontDefaults>` to fail and
  silently drop `ui`/`mono`. Rust `caution` now omits `"fallback"` when empty so native/Rust
  servers work immediately, but `caution-proto` should still accept `"fallback": null` for Go
  server interop.
