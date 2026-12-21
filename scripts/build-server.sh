#!/usr/bin/env bash
# Build the Rust server in release mode and stage a distributable folder
# containing the executable alongside the web/ and assets/ directories.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# Build WASM client first so web/pkg is up to date.
./scripts/build-wasm.sh

cargo build -p server --release

TARGET_DIR="$(cargo metadata --format-version 1 --no-deps | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
if [ -z "$TARGET_DIR" ]; then
    echo "error: could not determine cargo target directory" >&2
    exit 1
fi

DIST="$ROOT/dist/server"
rm -rf "$DIST"
mkdir -p "$DIST"

# Copy the release executable (handle .exe on Windows via glob).
# The web/ and assets/ trees are embedded into the binary at compile time,
# so only the executable (and the auto-generated data/ folder at runtime) is needed.
shopt -s nullglob
for exe in "$TARGET_DIR"/release/server "$TARGET_DIR"/release/server.exe; do
    if [ -f "$exe" ]; then
        cp "$exe" "$DIST/"
    fi
done
shopt -u nullglob

echo "Server build complete -> $DIST/"
echo "Run the executable inside $DIST/; it opens a terminal window and prompts for a port and a player limit (2 to 20)."