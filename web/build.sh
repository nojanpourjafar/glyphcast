#!/bin/sh
# Builds the wasm engine into web/pkg. Needs: rustup target add wasm32-unknown-unknown,
# cargo install wasm-bindgen-cli --version 0.2.130 (must match the wasm-bindgen crate in Cargo.toml).
set -e
cd "$(dirname "$0")/.."
cargo build --release --target wasm32-unknown-unknown --no-default-features --features web
wasm-bindgen --target web --no-typescript --out-dir web/pkg target/wasm32-unknown-unknown/release/glyphcast.wasm
echo "built web/pkg; serve with: python3 -m http.server -d web 8000"
