#!/bin/sh
# Runs all checks. Uses Google Chrome, or the browser in TABKOALA_BROWSER_PATH.
set -eu
cd "$(dirname "$0")"
export TABKOALA_BROWSER_PATH="${TABKOALA_BROWSER_PATH:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
[ -d node_modules ] || npm ci
npm run build
node test/ui.mjs "${1:-target/screenshots}"
cargo build --release --manifest-path src-tauri/Cargo.toml
cargo test --release --manifest-path src-tauri/Cargo.toml -- --nocapture
echo "All checks passed."
