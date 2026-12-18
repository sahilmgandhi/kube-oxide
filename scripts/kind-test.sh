#!/usr/bin/env bash
# Manual integration test against a kind cluster (no GitHub Actions).
# Requires: docker, kind, kubectl, cargo.
set -euo pipefail
cd "$(dirname "$0")/.."
CLUSTER="${CLUSTER:-kube-oxide-test}"
CTX="kind-$CLUSTER"
kind create cluster --name "$CLUSTER" --wait 120s
trap 'kind delete cluster --name "$CLUSTER"' EXIT
kubectl --context "$CTX" create deployment web --image=nginx:1.27 --replicas=2
kubectl --context "$CTX" expose deployment web --port=80
kubectl --context "$CTX" rollout status deployment/web --timeout=120s
# Exercise the kind cluster with our own binaries (cargo test only
# runs unit/mock tests and proves nothing about this cluster).
cargo build --bin kubectl-oxide --bin k9s-oxide
./target/debug/kubectl-oxide --context "$CTX" get deployment,pods,svc -A
./target/debug/kubectl-oxide --context "$CTX" describe deployment web
echo "Cluster up. Smoke-test the TUI against it:"
echo "  cargo run --bin k9s-oxide -- --context $CTX -c pods -A"
echo "Press enter to tear down."; read -r _
