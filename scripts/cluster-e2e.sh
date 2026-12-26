#!/usr/bin/env bash
# Disposable-cluster end-to-end checks (#103): the mutating paths
# a mock apiserver cannot prove (drain/PDB, cp, exec,
# port-forward, server-side apply, rollout, Helm lifecycle).
#
# Usage:
#   bash scripts/cluster-e2e.sh --context kind-test [options]
#   bash scripts/cluster-e2e.sh --context <ctx> --i-understand-disposable
#
# Options:
#   --context CTX              required; must look disposable
#                              (kind-*/k3d-*/staging/test) unless
#                              --i-understand-disposable is given
#   --i-understand-disposable  allow any context (it WILL mutate:
#                              creates/deletes a namespace, drains
#                              a node if --drain-node is given)
#   --oxide PATH               kube-oxide binary (default kube-oxide)
#   --kubectl PATH             upstream kubectl (default kubectl)
#   --helm PATH                upstream helm for cross-compat checks
#   --drain-node NODE          also test drain/uncordon on NODE
#   --watch-seconds N          watch soak duration (default 10)
#   --keep                     keep the test namespace afterwards
#
# Everything runs in one throwaway namespace, removed on exit
# unless --keep. Sections print PASS/FAIL/SKIP; exit is nonzero
# if any section fails.
set -u

CONTEXT=""
OXIDE="kube-oxide"
KUBECTL="kubectl"
HELM="helm"
DRAIN_NODE=""
WATCH_SECONDS=10
KEEP=0
DISPOSABLE_OK=0

while [ $# -gt 0 ]; do
  case "$1" in
    --context) CONTEXT="$2"; shift 2 ;;
    --oxide) OXIDE="$2"; shift 2 ;;
    --kubectl) KUBECTL="$2"; shift 2 ;;
    --helm) HELM="$2"; shift 2 ;;
    --drain-node) DRAIN_NODE="$2"; shift 2 ;;
    --watch-seconds) WATCH_SECONDS="$2"; shift 2 ;;
    --keep) KEEP=1; shift ;;
    --i-understand-disposable) DISPOSABLE_OK=1; shift ;;
    -h|--help) sed -n '2,32p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

if [ -z "$CONTEXT" ]; then
  echo "error: --context is required (the ambient current-context is never used)" >&2
  exit 2
fi
case "$CONTEXT" in
  kind-*|k3d-*|*staging*|*test*) ;;
  *)
    if [ "$DISPOSABLE_OK" -ne 1 ]; then
      echo "error: context '$CONTEXT' does not look disposable" >&2
      echo "       (want kind-*/k3d-*/staging/test, or pass --i-understand-disposable)" >&2
      exit 2
    fi
    ;;
esac
command -v "$OXIDE" >/dev/null 2>&1 || [ -x "$OXIDE" ] || {
  echo "error: kube-oxide binary not found: $OXIDE" >&2; exit 2; }
command -v "$KUBECTL" >/dev/null 2>&1 || {
  echo "error: upstream kubectl not found: $KUBECTL" >&2; exit 2; }

NS="kube-oxide-e2e-$$"
FAILURES=0
WORK="$(mktemp -d)"

ko() { "$OXIDE" kubectl --context "$CONTEXT" -n "$NS" "$@"; }
ku() { "$KUBECTL" --context "$CONTEXT" -n "$NS" "$@"; }
pass() { echo "PASS: $1"; }
fail() { echo "FAIL: $1"; FAILURES=$((FAILURES + 1)); }
skip() { echo "SKIP: $1"; }

cleanup() {
  if [ -n "$DRAIN_NODE" ]; then
    ku uncordon "$DRAIN_NODE" >/dev/null 2>&1 || true
  fi
  if [ "$KEEP" -ne 1 ]; then
    "$KUBECTL" --context "$CONTEXT" delete namespace "$NS" \
      --ignore-not-found --wait=false >/dev/null 2>&1 || true
  else
    echo "keeping namespace $NS"
  fi
  rm -rf "$WORK"
}
trap cleanup EXIT

echo "== setup: namespace $NS on context $CONTEXT"
"$KUBECTL" --context "$CONTEXT" create namespace "$NS" >/dev/null || {
  echo "error: cannot create namespace (cluster unreachable?)" >&2; exit 1; }

# --- apply (client-side) + rollout -------------------------------------
cat >"$WORK/app.yaml" <<'YAML'
apiVersion: apps/v1
kind: Deployment
metadata:
  name: e2e-app
spec:
  replicas: 2
  selector: {matchLabels: {app: e2e-app}}
  template:
    metadata: {labels: {app: e2e-app}}
    spec:
      containers:
        - name: app
          image: busybox:1.36
          command: ["sh", "-c", "while true; do sleep 3600; done"]
          ports: [{containerPort: 8080}]
---
apiVersion: v1
kind: Service
metadata:
  name: e2e-app
spec:
  selector: {app: e2e-app}
  ports: [{port: 80, targetPort: 8080}]
---
apiVersion: policy/v1
kind: PodDisruptionBudget
metadata:
  name: e2e-app
spec:
  minAvailable: 1
  selector: {matchLabels: {app: e2e-app}}
YAML
if ko apply -f "$WORK/app.yaml" >/dev/null 2>&1 &&
   ko rollout status deployment/e2e-app --timeout=120s >/dev/null 2>&1; then
  pass "apply + rollout status"
else
  fail "apply + rollout status"
fi

# --- server-side apply ---------------------------------------------------
if ko apply --server-side --force-conflicts -f "$WORK/app.yaml" >/dev/null 2>&1; then
  pass "apply --server-side"
else
  fail "apply --server-side"
fi

# --- exec ----------------------------------------------------------------
POD="$(ku get pods -l app=e2e-app -o jsonpath='{.items[0].metadata.name}' 2>/dev/null)"
if [ -n "$POD" ] && [ "$(ko exec "$POD" -- echo e2e-exec-ok 2>/dev/null)" = "e2e-exec-ok" ]; then
  pass "exec"
else
  fail "exec"
fi

# --- cp round-trip with sha256 ------------------------------------------
head -c 65536 /dev/urandom >"$WORK/payload.bin"
LOCAL_SHA="$(sha256sum "$WORK/payload.bin" 2>/dev/null | cut -d' ' -f1)"
[ -z "$LOCAL_SHA" ] && LOCAL_SHA="$(shasum -a 256 "$WORK/payload.bin" | cut -d' ' -f1)"
if [ -n "$POD" ] &&
   ko cp "$WORK/payload.bin" "$POD:/tmp/payload.bin" >/dev/null 2>&1 &&
   ko cp "$POD:/tmp/payload.bin" "$WORK/payload.back" >/dev/null 2>&1; then
  BACK_SHA="$(sha256sum "$WORK/payload.back" 2>/dev/null | cut -d' ' -f1)"
  [ -z "$BACK_SHA" ] && BACK_SHA="$(shasum -a 256 "$WORK/payload.back" | cut -d' ' -f1)"
  if [ "$LOCAL_SHA" = "$BACK_SHA" ]; then
    pass "cp round-trip sha256"
  else
    fail "cp round-trip sha256 ($LOCAL_SHA != $BACK_SHA)"
  fi
else
  fail "cp round-trip"
fi

# --- port-forward ---------------------------------------------------------
if [ -n "$POD" ]; then
  ko exec "$POD" -- sh -c \
    'while true; do printf "HTTP/1.0 200 OK\r\n\r\ne2e-pf-ok" | nc -l -p 8080; done' \
    >/dev/null 2>&1 &
  EXEC_PID=$!
  sleep 2
  ko port-forward "pod/$POD" 18080:8080 >/dev/null 2>&1 &
  PF_PID=$!
  sleep 2
  BODY="$(curl -s --max-time 5 http://127.0.0.1:18080/ 2>/dev/null || true)"
  kill "$PF_PID" "$EXEC_PID" >/dev/null 2>&1 || true
  wait "$PF_PID" 2>/dev/null || true
  if [ "$BODY" = "e2e-pf-ok" ]; then
    pass "port-forward"
  else
    fail "port-forward (got: $BODY)"
  fi
else
  fail "port-forward (no pod)"
fi

# --- rollout restart/undo -------------------------------------------------
if ko rollout restart deployment/e2e-app >/dev/null 2>&1 &&
   ko rollout status deployment/e2e-app --timeout=120s >/dev/null 2>&1 &&
   ko rollout undo deployment/e2e-app >/dev/null 2>&1 &&
   ko rollout status deployment/e2e-app --timeout=120s >/dev/null 2>&1; then
  pass "rollout restart + undo"
else
  fail "rollout restart + undo"
fi

# --- drain / PDB ------------------------------------------------------------
if [ -n "$DRAIN_NODE" ]; then
  # PDB minAvailable=1 with 2 replicas: drain must evict at most
  # one e2e pod at a time and complete; then uncordon.
  if ko drain "$DRAIN_NODE" --ignore-daemonsets --delete-emptydir-data \
       --timeout=180s >/dev/null 2>&1 &&
     ko uncordon "$DRAIN_NODE" >/dev/null 2>&1; then
    pass "drain (PDB-respecting) + uncordon"
  else
    fail "drain (PDB-respecting) + uncordon"
    ku uncordon "$DRAIN_NODE" >/dev/null 2>&1 || true
  fi
else
  skip "drain/PDB (pass --drain-node NODE on a multi-node disposable cluster)"
fi

# --- watch soak -------------------------------------------------------------
echo "== watch soak ${WATCH_SECONDS}s"
"$OXIDE" kubectl --context "$CONTEXT" -n "$NS" get pods -w \
  >"$WORK/watch.out" 2>"$WORK/watch.err" &
WPID=$!
RSS_START=$(ps -o rss= -p "$WPID" | tr -d ' ')
sleep 2
"$KUBECTL" --context "$CONTEXT" -n "$NS" run e2e-watch-probe \
  --image busybox --restart=Never -- sleep 300 >/dev/null 2>&1 || true
"$KUBECTL" --context "$CONTEXT" -n "$NS" patch pod e2e-watch-probe \
  --type merge -p '{"metadata":{"labels":{"soak":"1"}}}' >/dev/null 2>&1 || true
sleep 2
"$KUBECTL" --context "$CONTEXT" -n "$NS" delete pod e2e-watch-probe \
  --ignore-not-found --wait=false >/dev/null 2>&1 || true
REMAINING=$((WATCH_SECONDS - 4))
if [ "$REMAINING" -gt 0 ]; then
  sleep "$REMAINING"
fi
RSS_END=$(ps -o rss= -p "$WPID" | tr -d ' ')
if ! kill -0 "$WPID" 2>/dev/null; then
  fail "watch soak process died early"
  kill -INT "$WPID" 2>/dev/null || true
  wait "$WPID" 2>/dev/null || true
elif grep -q e2e-watch-probe "$WORK/watch.out" && [ ! -s "$WORK/watch.err" ]; then
  kill -INT "$WPID" 2>/dev/null || true
  wait "$WPID" 2>/dev/null || true
  pass "watch soak streamed e2e-watch-probe, RSS ${RSS_START} -> ${RSS_END} KiB"
else
  kill -INT "$WPID" 2>/dev/null || true
  wait "$WPID" 2>/dev/null || true
  fail "watch soak missing streamed event or stderr non-empty"
fi

# --- Helm lifecycle + cross-compat -----------------------------------------
mkdir -p "$WORK/chart/templates"
cat >"$WORK/chart/Chart.yaml" <<'YAML'
apiVersion: v2
name: e2e-chart
version: 0.1.0
YAML
cat >"$WORK/chart/values.yaml" <<'YAML'
replicas: 1
YAML
cat >"$WORK/chart/templates/deployment.yaml" <<'YAML'
apiVersion: apps/v1
kind: Deployment
metadata:
  name: {{ .Release.Name }}-chart
spec:
  replicas: {{ .Values.replicas }}
  selector: {matchLabels: {app: e2e-chart}}
  template:
    metadata: {labels: {app: e2e-chart}}
    spec:
      containers:
        - name: app
          image: busybox:1.36
          command: ["sh", "-c", "while true; do sleep 3600; done"]
YAML
if "$OXIDE" helm --kube-context "$CONTEXT" -n "$NS" install e2e-rel "$WORK/chart" \
     --wait --timeout 120s >/dev/null 2>&1 &&
   "$OXIDE" helm --kube-context "$CONTEXT" -n "$NS" upgrade e2e-rel "$WORK/chart" \
     --set replicas=2 --wait --timeout 120s >/dev/null 2>&1 &&
   "$OXIDE" helm --kube-context "$CONTEXT" -n "$NS" rollback e2e-rel 1 \
     --wait --timeout 120s >/dev/null 2>&1; then
  pass "helm install/upgrade/rollback (oxide)"
else
  fail "helm install/upgrade/rollback (oxide)"
fi
if command -v "$HELM" >/dev/null 2>&1; then
  # Cross-compat: upstream helm must read the oxide-written release,
  # and oxide must read an upstream-written one.
  if "$HELM" --kube-context "$CONTEXT" -n "$NS" list 2>/dev/null | grep -q e2e-rel &&
     "$HELM" --kube-context "$CONTEXT" -n "$NS" uninstall e2e-rel >/dev/null 2>&1 &&
     "$HELM" --kube-context "$CONTEXT" -n "$NS" install e2e-up "$WORK/chart" \
       --wait --timeout 120s >/dev/null 2>&1 &&
     "$OXIDE" helm --kube-context "$CONTEXT" -n "$NS" list 2>/dev/null | grep -q e2e-up &&
     "$OXIDE" helm --kube-context "$CONTEXT" -n "$NS" uninstall e2e-up >/dev/null 2>&1; then
    pass "helm cross-compat (upstream reads oxide release and vice versa)"
  else
    fail "helm cross-compat"
  fi
else
  skip "helm cross-compat (upstream helm not found)"
  "$OXIDE" helm --kube-context "$CONTEXT" -n "$NS" uninstall e2e-rel \
    >/dev/null 2>&1 || true
fi

echo "== done: $FAILURES failure(s)"
[ "$FAILURES" -eq 0 ]
