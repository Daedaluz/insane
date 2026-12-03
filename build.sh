#!/bin/sh
# Builds inSANE: first the dust-mask plug-in (WebAssembly, embedded into the app), then the app.
# Extra arguments go to the app's cargo build (e.g. ./build.sh --release is the default anyway).
set -e
cd "$(dirname "$0")"
cargo build -p photocraft-dust-mask --profile wasm --target wasm32-unknown-unknown
cargo build --release -p insane "$@"
echo "built target/release/insane"
