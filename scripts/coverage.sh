#!/bin/sh
# Measure test coverage with cargo-llvm-cov (install: cargo install cargo-llvm-cov).
set -eu
command -v cargo-llvm-cov >/dev/null 2>&1 || { echo "cargo-llvm-cov not installed: cargo install cargo-llvm-cov" >&2; exit 1; }
cargo llvm-cov --locked --summary-only
