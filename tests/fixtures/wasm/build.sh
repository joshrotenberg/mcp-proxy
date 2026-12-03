#!/bin/sh
# Rebuild tools.wasm from guest/. Needs the wasm32-wasip2 target:
#   rustup target add wasm32-wasip2
set -eu
cd "$(dirname "$0")/guest"
cargo build --release --target wasm32-wasip2
cp target/wasm32-wasip2/release/wasm_test_guest.wasm ../tools.wasm
