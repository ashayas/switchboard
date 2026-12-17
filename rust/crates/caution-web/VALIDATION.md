# Validation

- `cargo test -p caution-web --target-dir target/caution-web`: 2 passed.
  Covers wasm decompression/magic, routing, HTML escaping, gzip negotiation,
  weak ETags and versioned cache behavior.
- Native `cargo check --manifest-path wasm/Cargo.toml --locked`: passes.
- Two `./build.sh` runs produced identical SHA-256
  `c3358a8b375d30ba82af56a3e0cec12c2546b4c1c7636e1eba4516ecd8ba5f8f`.
- `./build.sh`: passes using the pinned esbuild lockfile. Output is staged,
  never overwrites the shipping Go asset pair.
- Wasm entry build passes: `RUSTC="$(rustup which --toolchain stable rustc)"
  rustup run stable cargo build --manifest-path wasm/Cargo.toml
  --target wasm32-unknown-unknown`. build.sh uses this toolchain explicitly,
  without changing global PATH. JS binding generation still requires the pinned
  wasm-bindgen CLI; no tool installation was performed.
- Browser end-to-end mount/patch/input verification deferred until SDK Serve is
  connected. Rust renderer integration remains pending as listed in NEEDS.md.
