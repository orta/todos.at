#!/bin/sh
# Builds the engine's C library (rust/attodo-ffi) for this machine, where
# Attodo.csproj looks for it: rust/target/release/libattodo.{dylib,so} or
# attodo.dll. Needs Rust (rustup picks the toolchain in rust/rust-toolchain.toml).
set -eu
cd "$(dirname "$0")/../rust"
cargo build -p attodo-ffi --release "$@"
ls target/release/libattodo.dylib target/release/libattodo.so target/release/attodo.dll 2>/dev/null || true
