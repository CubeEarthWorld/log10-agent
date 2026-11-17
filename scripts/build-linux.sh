#!/usr/bin/env bash
# Cross-builds a static x86_64-unknown-linux-musl `log10` (no C toolchain: the workspace bans
# ring/aws-lc/openssl, so rust-lld links pure Rust). Default target dir; release profile.
# Output: target/x86_64-unknown-linux-musl/release/log10
set -euo pipefail
cd "$(dirname "$0")/.."
T=x86_64-unknown-linux-musl
rustup target add "$T"
RUSTFLAGS="${RUSTFLAGS:-} -C linker=rust-lld -C link-self-contained=yes" \
  cargo build --release --target "$T" -p log10
ls -l "target/$T/release/log10"
