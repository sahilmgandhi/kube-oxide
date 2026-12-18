#!/usr/bin/env bash
# Pre-release security/quality gates (#39). No GitHub Actions (owner
# rule): run locally before ./scripts/release.sh --publish.
#   ./scripts/pre-release.sh [--sbom]
set -euo pipefail
cd "$(dirname "$0")/.."

# Fail fast: list every missing prerequisite before long builds.
missing=""
for tool in cargo rustfmt go cmake cc python3; do
  command -v "$tool" >/dev/null || missing="$missing $tool"
done
command -v cargo-audit >/dev/null || command -v cargo-deny >/dev/null || missing="$missing cargo-audit-or-cargo-deny"
if [ -n "$missing" ]; then
  echo "ERROR: missing prerequisites:$missing" >&2
  echo "Install: go/cmake/cc via brew, cargo-audit via cargo install cargo-audit" >&2
  exit 1
fi

echo "== fmt"; cargo fmt --check
echo "== clippy"; cargo clippy --locked --all-targets -- -D warnings
echo "== test"; cargo test --locked
# FIPS variant must at least compile (#55): `ring`/`fips` are
# mutually exclusive and startup asserts the aws-lc-rs provider
# reports FIPS mode. Needs Go, CMake, and a C compiler
# (aws-lc-fips-sys builds AWS-LC from source); gate not skipped.
echo "== fips build check"
cargo check --locked --no-default-features --features fips
echo "== audit"
if command -v cargo-audit >/dev/null; then
  cargo audit
elif command -v cargo-deny >/dev/null; then
  cargo deny check advisories
else
  echo "ERROR: install cargo-audit (cargo install cargo-audit) - gate not skipped" >&2
  exit 1
fi
# k9so.rs is a copy of main.rs; keep them identical (#32 class).
diff -q src/main.rs src/bin/k9so.rs

if [ "${1:-}" = "--sbom" ]; then
  echo "== SBOM (CycloneDX from Cargo.lock)"
  mkdir -p dist
  python3 scripts/sbom.py > dist/sbom.cdx.json
  echo "wrote dist/sbom.cdx.json"
fi
echo "all gates passed"
