#!/bin/sh
# Rebuild the copied TS host without touching the pinned Go wasm/runtime pair.
set -eu
cd "$(dirname "$0")"
npm ci --ignore-scripts --no-audit --no-fund
case "${1:-go}" in
  go)
    mkdir -p dist-go
    node_modules/.bin/esbuild web/terminal.ts --bundle --format=esm --target=es2022 --minify --outfile=dist-go/app.js
    # Keep bundle.hash: this is the upstream source identity, also embedded in Go wasm.
    ;;
  rust)
    command -v wasm-bindgen >/dev/null || { echo 'Install wasm-bindgen-cli 0.2.106 first' >&2; exit 1; }
    test "$(wasm-bindgen --version)" = 'wasm-bindgen 0.2.106' || { echo 'Expected wasm-bindgen-cli 0.2.106' >&2; exit 1; }
    rustup run stable cargo generate-lockfile --manifest-path wasm/Cargo.toml
    CARGO_TARGET_DIR="$PWD/wasm/target" RUSTC="$(rustup which --toolchain stable rustc)" rustup run stable cargo build --manifest-path wasm/Cargo.toml --locked --target wasm32-unknown-unknown --release
    mkdir -p dist-rust
    wasm-bindgen wasm/target/wasm32-unknown-unknown/release/caution_web_terminal.wasm --target web --out-dir dist-rust
    node_modules/.bin/esbuild web/terminal-rust.ts --bundle --format=esm --target=es2022 --minify --external:/caution_web_terminal.js --outfile=dist-rust/app.js
    ;;
  *) echo 'Usage: ./build.sh [go|rust]' >&2; exit 2 ;;
esac
