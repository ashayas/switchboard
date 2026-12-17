# Browser assets integration

`caution_web::assets()` returns a cheap framework-neutral `Assets` value.
Pass `AssetRequest { path, query, accept_encoding, if_none_match }` to `.serve()`.
`query` excludes the leading `?`. Copy the resulting `status`, `headers` and
`body` into your HTTP response. `None` means the SDK should continue routing or
return 404. Restrict this handler to GET/HEAD; for HEAD omit the response body.

Routes: `/` serves the host page, `/app.js` the embedded ES module, `/term.wasm`
the embedded terminal. WebSocket `/ws`, font storage `/fonts/{hash}`, application
routes and authentication belong to the SDK. These assets require no credentials.

Use `host_page(HostPageOptions { title: "Switchboard" })` for custom HTML titles;
HTML is escaped. The canvas id is `root`; assets and WebSocket use absolute root
paths. Match Go's root mounting rather than serving under a URL prefix.

Wasm responses negotiate gzip (including q=0 exclusion), set Vary: Accept-Encoding,
and lazily decompress once for clients without gzip support. Both static assets
support weak ETag conditional GET and immutable caching for `?v=<bundle_hash()>`.
Unversioned requests use no-cache; the host page always uses no-cache.
`APP_JS` and `TERM_WASM_GZIP` also expose the underlying static bytes.

The MIT Go caution v1.9.3 bundle and wasm are embedded together unmodified;
see LICENSE.caution. The copied Go wasm_exec runtime carries its own BSD notice.
`embedded/bundle.hash` is the Go source fingerprint, also compiled into the wasm.
The SDK must advertise this fingerprint for the Go host's bundle-change check.

## Rebuilding

Run `./build.sh` here with Node/npm installed. `npm ci` installs esbuild pinned by
package-lock.json; the script bundles the checked-in TypeScript and Go runtime.
Output goes to ignored `dist-go/app.js`; shipping embedded assets remain unchanged.
No Go installation is needed. It deliberately preserves the matching Go wasm and
source hash. When changing sources for release, rebuild the Go wasm/source hash
as a matched set upstream or finish the Rust integration before changing cache keys.

`./build.sh rust` uses rustup stable and an explicit RUSTC path (avoiding
Homebrew compiler selection) to build the separate experimental wasm crate with Rust's
wasm32-unknown-unknown target and wasm-bindgen-cli **0.2.106**, then bundles the
Rust host into ignored `dist-rust/`. Serve its generated JS/wasm files alongside
its app.js to experiment. This does not replace embedded shipping assets.
The Rust start binding currently returns an explicit pending-integration error;
see NEEDS.md for the client/gpu contract. wgpu WebGL2 integration and a real
browser mount/patch/input round trip remain to be verified once those APIs land.

The wasm Cargo.lock is generated locally and ignored per repository integration
rules. Direct wasm dependencies are pinned; transitive resolution may change.
