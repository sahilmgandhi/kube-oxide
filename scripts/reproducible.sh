#!/bin/sh
# Verify reproducible build of the kube-oxide crate: build twice
# (cleaning only this package between runs; dependencies are
# pinned by Cargo.lock and rebuilt identically by cargo) with a
# fixed SOURCE_DATE_EPOCH, compare binary hashes.
# Usage: scripts/reproducible.sh [--release]
set -eu
cd "$(dirname "$0")/.."
PROFILE=debug; FLAG=""
[ "${1:-}" = "--release" ] && { PROFILE=release; FLAG=--release; }
export SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-1700000000}"
export CARGO_INCREMENTAL=0
for i in 1 2; do
  cargo clean --locked -p kube-oxide $FLAG 2>/dev/null || cargo clean -p kube-oxide
  cargo build --locked $FLAG 2>/dev/null
  eval "h$i=$(sha256sum target/$PROFILE/kube-oxide | cut -d' ' -f1)"
done
echo "build1 $h1"
echo "build2 $h2"
[ "$h1" = "$h2" ] && echo "REPRODUCIBLE ($PROFILE)" || { echo "NOT REPRODUCIBLE ($PROFILE)"; exit 1; }
