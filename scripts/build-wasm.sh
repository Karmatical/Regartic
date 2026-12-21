#!/usr/bin/env bash
# Build the Rust client to WebAssembly and emit JS glue into web/pkg.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if ! command -v wasm-bindgen >/dev/null 2>&1; then
    echo "error: wasm-bindgen CLI not found. Install it with: cargo install wasm-bindgen-cli --locked" >&2
    exit 1
fi

# Respect any custom target-dir (e.g. ~/.cargo/config.toml).
TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
if [ -z "$TARGET_DIR" ]; then
    echo "error: could not determine cargo target directory" >&2
    exit 1
fi

cargo build -p client --target wasm32-unknown-unknown --release

rm -rf web/pkg
wasm-bindgen \
    --target web \
    --out-dir web/pkg \
    --out-name client \
    "$TARGET_DIR/wasm32-unknown-unknown/release/client.wasm"

echo "WASM build complete -> web/pkg/"
