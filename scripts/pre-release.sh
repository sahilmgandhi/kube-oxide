#!/usr/bin/env bash
# Pre-release security/quality gates (#39). No GitHub Actions (owner
# rule): run locally before ./scripts/release.sh --publish.
#   ./scripts/pre-release.sh [--sbom]
set -euo pipefail
cd "$(dirname "$0")/.."
case "${1:-}" in
  ""|--sbom) ;;
  *) echo "usage: $0 [--sbom]" >&2; exit 2 ;;
esac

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

echo "== script exec bits"
# Snapshot pushes strip +x (#99): fail loudly if any script lost it.
not_exec=""
for f in scripts/*.sh scripts/*.py; do
  [ -x "$f" ] || not_exec="$not_exec $f"
done
if [ -n "$not_exec" ]; then
  echo "ERROR: scripts not executable:$not_exec" >&2
  echo "Fix: git update-index --chmod=+x scripts/*.sh scripts/*.py" >&2
  exit 1
fi
JOBS=$(( $(nproc) / 2 )); [ "$JOBS" -lt 1 ] && JOBS=1
default_pid=""
fips_pid=""
(
  echo "== fmt"
  cargo fmt --check
  echo "== clippy"
  cargo clippy --locked --all-targets -j "$JOBS" -- -D warnings
  echo "== test"
  cargo test --locked -j "$JOBS"
) &
default_pid=$!
(
  export KUBE_OXIDE_FIPS_ALLOW_HTTP=1
  echo "== fips build + test + smoke (#100: check alone never links)"
  cargo build --locked --no-default-features --features fips -j "$JOBS" --target-dir target/fips-debug
  cargo test --locked --no-default-features --features fips -j "$JOBS" --target-dir target/fips-debug
  # macOS: FIPS module is a dylib with an @rpath install name and
  # aws-lc-fips-sys leaves it under target/fips-debug/debug/build/.../artifacts/,
  # so running the binary directly (unlike cargo test, which sets
  # DYLD_FALLBACK_LIBRARY_PATH) crashes in dyld. build.rs copies it
  # next to the binary; do it again here in case that copy is stale
  # or was deleted. Linux links FIPS statically: no-op there.
  if [ "$(uname -s)" = Darwin ]; then
    # Oldest first so the newest hash dir wins on name collisions.
    find target/fips-debug/debug/build/aws-lc-fips-sys -name 'libaws_lc_fips*.dylib' -type f 2>/dev/null |
      while IFS= read -r dylib; do cp -f "$dylib" target/fips-debug/debug/; done || true
  fi
  ./target/fips-debug/debug/kube-oxide --version
  echo "== fips dependency graph audit"
  if cargo tree --locked --no-default-features --features fips      | grep -Eq '^[[:space:]│├└─]*(ring|bcrypt|sha2) v'; then
    echo "ERROR: non-FIPS crypto crate (ring/bcrypt/sha2) found in FIPS feature graph" >&2
    exit 1
  fi
) &
fips_pid=$!
rc=0
for pid in "$default_pid" "$fips_pid"; do wait "$pid" || rc=1; done
if [ "$rc" != 0 ]; then
  echo "ERROR: one or more pre-release gate groups failed" >&2
  exit 1
fi
# On Linux also assert the binary has no ring_core symbols
if [ "$(uname -s)" = Linux ]; then
  nm -u target/debug/kube-oxide 2>/dev/null | grep -i ring_core >/dev/null && {
    echo "ERROR: binary contains ring_core symbols (non-FIPS crypto)" >&2
    exit 1
  }
fi
echo "== audit"
if command -v cargo-audit >/dev/null; then
  cargo audit
elif command -v cargo-deny >/dev/null; then
  cargo deny check advisories
else
  echo "ERROR: install cargo-audit (cargo install cargo-audit) - gate not skipped" >&2
  exit 1
fi

if [ "${1:-}" = "--sbom" ]; then
  echo "== SBOM (CycloneDX from Cargo.lock)"
  mkdir -p dist
  python3 scripts/sbom.py > dist/sbom.cdx.json
  # Default SBOM must not claim uncompiled FIPS crates or emit
  # invalid SPDX `/` license expressions (#133).
  python3 - <<'PYEOF'
import json
d = json.load(open("dist/sbom.cdx.json"))
names = {c["name"] for c in d["components"]}
assert "aws-lc-fips-sys" not in names, "FIPS crate in default SBOM"
bad = [c["name"] for c in d["components"]
       if any("/" in (l.get("expression") or "")
              for l in c.get("licenses", []))]
assert not bad, f"slash license expressions: {bad}"
PYEOF
  echo "wrote dist/sbom.cdx.json"
fi
echo "all gates passed"
