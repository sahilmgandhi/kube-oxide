#!/usr/bin/env bash
# Cross-platform smoke test (#31): every binary starts, reports a
# version, and works offline where it should. No cluster needed.
#   ./scripts/smoke.sh [--docker] [bindir]
# bindir defaults to target/debug (build first: cargo build).
# --docker additionally builds the Dockerfile and runs a TLS-capable
# binary inside it (skipped with a message if docker is unavailable).
set -euo pipefail
cd "$(dirname "$0")/.."

DOCKER=0
BINDIR="target/debug"
for arg in "$@"; do
  case "$arg" in
    --docker) DOCKER=1 ;;
    *) BINDIR="$arg" ;;
  esac
done

echo "== platform: $(uname -s) $(uname -m), bindir: $BINDIR"
fail=0
check() { # name, then command...
  local name="$1"; shift
  if out="$("$@" 2>&1)"; then
    echo "ok   $name: $(echo "$out" | head -1)"
  else
    echo "FAIL $name: $out" >&2
    fail=1
  fi
}

# Short names are symlinks to the multicall binaries (#86).
for pair in "k9so k9s-oxide" "ko-ctl kubectl-oxide" "h-o helm-oxide" "k-o krew-oxide"; do
  set -- $pair; [ -x "$BINDIR/$1" ] || ln -sf "$2" "$BINDIR/$1"
done
for bin in k9s-oxide k9so kubectl-oxide ko-ctl helm-oxide h-o krew-oxide k-o; do
  if [ ! -x "$BINDIR/$bin" ]; then
    echo "FAIL $bin missing/not executable in $BINDIR" >&2
    fail=1
  fi
done

check "k9s-oxide version"    "$BINDIR/k9s-oxide" version
check "k9so version"         "$BINDIR/k9so" version
check "kubectl-oxide version" "$BINDIR/kubectl-oxide" version --client
check "ko-ctl help"          "$BINDIR/ko-ctl" --help
check "helm-oxide version"   "$BINDIR/helm-oxide" version
check "h-o help"             "$BINDIR/h-o" --help
check "krew-oxide version"   "$BINDIR/krew-oxide" version
check "k-o help"             "$BINDIR/k-o" --help

# Offline surfaces: demo data, conform without a cluster, strict flags.
check "k9s-oxide demo pulse" "$BINDIR/k9s-oxide" --demo pulse
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
cat > "$tmp/cm.yaml" <<'YAML'
apiVersion: v1
kind: ConfigMap
metadata: {name: smoke}
data: {k: v}
YAML
check "conform offline" env KUBECONFIG=/nonexistent "$BINDIR/kubectl-oxide" conform "$tmp/cm.yaml"
if "$BINDIR/kubectl-oxide" get pods --definitely-not-a-flag >/dev/null 2>&1; then
  echo "FAIL strict flag parsing accepted an unknown flag" >&2
  fail=1
else
  echo "ok   strict flag parsing rejects unknown flags"
fi

if [ "$DOCKER" = 1 ]; then
  if command -v docker >/dev/null; then
    echo "== docker build"
    docker build -t kube-oxide-smoke .
    check "docker k9s-oxide version" docker run --rm kube-oxide-smoke version
    # TLS smoke: CA bundle present so https apiservers verify.
    check "docker ca-certificates" docker run --rm --entrypoint sh kube-oxide-smoke \
      -c 'test -s /etc/ssl/certs/ca-certificates.crt && echo ca-bundle-present'
  else
    echo "skip docker smoke: docker not available"
  fi
fi

[ "$fail" = 0 ] && echo "smoke: all checks passed" || { echo "smoke: FAILURES" >&2; exit 1; }
