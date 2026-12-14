#!/usr/bin/env bash
# envtest-style: run etcd + kube-apiserver binaries directly (no Docker).
# Download kubebuilder envtest assets, then point kube-oxide at them.
set -euo pipefail
ASSETS="${ENVTEST_ASSETS:-$HOME/.local/share/kubebuilder-envtest}"
if [ ! -x "$ASSETS/kube-apiserver" ]; then
  echo "Install envtest assets first:"
  echo "  go install sigs.k8s.io/controller-runtime/tools/setup-envtest@latest"
  echo "  setup-envtest use -p path  # then set ENVTEST_ASSETS to that dir"
  exit 1
fi
echo "Assets: $ASSETS"
ls "$ASSETS"
echo "Start etcd + apiserver via your envtest harness, export KUBECONFIG, then:"
echo "  cargo run -- -c pods -A"
