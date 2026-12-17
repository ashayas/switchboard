//! Browser entry boundary. The Go terminal remains the shipping implementation.
use wasm_bindgen::prelude::*;

/// Receives HostCallbacks & PlatformCallbacks and must eventually return WasmTerm.
/// Fail visibly until the client/gpu integration lands; never publish a fake terminal.
#[wasm_bindgen]
pub fn start(_host: JsValue) -> Result<JsValue, JsValue> {
    Err(js_sys::Error::new(
        "Rust terminal integration pending: use the embedded Go terminal (see caution-web/NEEDS.md)",
    ).into())
}
