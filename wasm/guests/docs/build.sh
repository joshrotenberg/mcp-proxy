#!/bin/sh
# Build ../docs.wasm. Needs the wasm32-wasip2 target:
#   rustup target add wasm32-wasip2
set -eu
cd "$(dirname "$0")"
cargo build --release --locked --target wasm32-wasip2
cp target/wasm32-wasip2/release/docs.wasm ../docs.wasm
