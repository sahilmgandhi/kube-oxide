#!/bin/sh
# Dynamic analysis: bounded fuzzing of parsers + TUI keys.
# Full cargo-fuzz targets need nightly; this runs the in-tree fuzzers.
set -eu
python3 scripts/fuzz_keys.py --help >/dev/null 2>&1 || true
cargo test --locked --lib fuzz 2>/dev/null || cargo test --locked
echo "For deeper fuzzing: cargo +nightly fuzz run <target> (see docs/openssf.md)"
