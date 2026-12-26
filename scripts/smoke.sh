#!/usr/bin/env bash
# Cross-platform smoke test (#31): the multicall binary starts
# under every tool name, reports a version, and works offline
# where it should. No cluster needed.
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
    --*) echo "usage: $0 [--docker] [bindir]" >&2; exit 2 ;;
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

# One multicall binary (#86): all eight tool names are symlinks to
# kube-oxide. (Re)link names that are missing or already symlinks;
# a regular file is left alone (e.g. an installed copy).
if [ ! -x "$BINDIR/kube-oxide" ]; then
  echo "FAIL kube-oxide missing/not executable in $BINDIR" >&2
  fail=1
fi
for bin in k9s-oxide k9s-o kubectl-oxide ko-ctl helm-oxide h-o krew-oxide k-o; do
  if [ -x "$BINDIR/kube-oxide" ] && { [ -L "$BINDIR/$bin" ] || [ ! -e "$BINDIR/$bin" ]; }; then
    ln -sf kube-oxide "$BINDIR/$bin"
  fi
  if [ ! -x "$BINDIR/$bin" ]; then
    echo "FAIL $bin missing/not executable in $BINDIR" >&2
    fail=1
  fi
done

check "k9s-oxide version"    "$BINDIR/k9s-oxide" version
check "k9s-o version"        "$BINDIR/k9s-o" version
check "kubectl-oxide version" "$BINDIR/kubectl-oxide" version --client
check "ko-ctl help"          "$BINDIR/ko-ctl" --help
check "helm-oxide version"   "$BINDIR/helm-oxide" version
check "h-o help"             "$BINDIR/h-o" --help
check "krew-oxide version"   "$BINDIR/krew-oxide" version
check "k-o help"             "$BINDIR/k-o" --help
check "kube-oxide usage"     "$BINDIR/kube-oxide" --help
check "kube-oxide k9s version"    "$BINDIR/kube-oxide" k9s version
check "kube-oxide kubectl version" "$BINDIR/kube-oxide" kubectl version --client
check "kube-oxide helm version"   "$BINDIR/kube-oxide" helm version
check "kube-oxide krew version"   "$BINDIR/kube-oxide" krew version

# Offline surfaces: demo data, conform without a cluster, strict flags.
check "k9s-oxide demo pulse" "$BINDIR/k9s-oxide" --demo pulse
check "kube-oxide k9s demo pulse" "$BINDIR/kube-oxide" k9s --demo pulse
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
    check "docker kube-oxide version" docker run --rm kube-oxide-smoke version
    check "docker kube-oxide helm version" docker run --rm kube-oxide-smoke helm version
    check "docker kubectl-oxide symlink" docker run --rm --entrypoint kubectl-oxide kube-oxide-smoke version --client
    # TLS smoke: CA bundle present so https apiservers verify.
    check "docker ca-certificates" docker run --rm --entrypoint sh kube-oxide-smoke \
      -c 'test -s /etc/ssl/certs/ca-certificates.crt && echo ca-bundle-present'
  else
    echo "skip docker smoke: docker not available"
  fi
fi

[ "$fail" = 0 ] && echo "smoke: all checks passed" || { echo "smoke: FAILURES" >&2; exit 1; }
