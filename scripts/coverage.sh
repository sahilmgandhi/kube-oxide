#!/bin/sh
# Measure test coverage with cargo-llvm-cov and enforce a floor.
# Install: cargo install cargo-llvm-cov (needs llvm-tools-preview).
# Floor is the measured 2026-12-30 line coverage rounded down;
# raise it as coverage improves (target: 80%, OpenSSF silver).
set -eu
command -v cargo-llvm-cov >/dev/null 2>&1 || { echo "cargo-llvm-cov not installed: cargo install cargo-llvm-cov" >&2; exit 1; }
cargo llvm-cov --locked --summary-only --fail-under-lines 80
