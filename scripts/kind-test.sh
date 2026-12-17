#!/usr/bin/env bash
# Manual integration test against a kind cluster (no GitHub Actions).
# Requires: docker, kind, kubectl, cargo.
set -euo pipefail
CLUSTER="${CLUSTER:-kube-oxide-test}"
kind create cluster --name "$CLUSTER" --wait 120s
trap 'kind delete cluster --name "$CLUSTER"' EXIT
kubectl create deployment web --image=nginx:1.27 --replicas=2
kubectl expose deployment web --port=80
kubectl rollout status deployment/web --timeout=120s
cargo test
echo "Cluster up. Smoke-test the TUI against it:"
echo "  cargo run --bin k9s-oxide -- -c pods -A"
echo "Press enter to tear down."; read -r _
