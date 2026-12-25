#!/usr/bin/env bash
# Full e2e without Docker/kind: envtest apiserver (scripts/envtest.sh)
# + kube-scheduler + KWOK (kubernetes-sigs/kwok) simulating a kubelet.
# Verified 2026-12-14: pods Running, logs, exec/shell, port-forward
# all work through the real apiserver -> KWOK kubelet endpoint.
# Docker/kind/k3d cannot run in the Muse VM: seccomp blocks setns
# (EPERM even to own net namespace, so runc cannot join container
# namespaces), cgroup2 has no delegated controllers, and NET_ADMIN/
# NET_RAW are missing. Full k3s dies on the cpu cgroup; rootless k3s
# needs ip_forward=1. Verified 2026-12-19.
# What does work: k3s control plane only (--disable-agent
# --egress-selector-mode=disabled --flannel-backend=none
# --disable=traefik,servicelb,metrics-server,local-storage) + KWOK
# fake kubelet with a cert signed by the k3s server CA. Smoke passed:
# apply/get/rollout/describe/logs/exec/cp download/helm install+
# uninstall/delete --wait. cp upload hangs under upstream kubectl
# too (KWOK local-exec stdin), not a kube-oxide bug. KWOK is a
# single static binary and needs none of that.
#
# Prereqs: ~/tools/k8s/{etcd,kube-apiserver,kube-controller-manager,
# kube-scheduler}, ~/tools/kwok, ~/tools/kubectl (see envtest.sh).
set -euo pipefail
WORK="${K8S_TEST_DIR:-$HOME/k8s-test}"
BIN="${K8S_BIN:-$HOME/tools/k8s}"
KUBECTL="${KUBECTL:-$HOME/tools/kubectl}"
KWOK="${KWOK_BIN:-$HOME/tools/kwok}"
KWOK_VERSION="${KWOK_VERSION:-v0.8.0}"
# Pinned commit for v0.8.0 (mutable tags can move, #57); stage
# files below are sha256-verified after download/cache hit.
KWOK_REF="${KWOK_REF:-156033d7df7ea0e09cea82b715fe566ea68aeeb4}"
export KUBECONFIG="$WORK/kubeconfig"
mkdir -p "$WORK/pids"
if [ "${1:-}" = "--stop" ]; then
  for name in kwok scheduler; do
    pidfile="$WORK/pids/$name.pid"
    if [ -f "$pidfile" ]; then
      kill "$(cat "$pidfile")" 2>/dev/null || true
      rm -f "$pidfile"
    fi
  done
  bash "$(dirname "$0")/envtest.sh" --stop
  exit 0
fi
bash "$(dirname "$0")/envtest.sh"
mkdir -p "$WORK/kwok-stages"
cd "$WORK/kwok-stages"
base="https://raw.githubusercontent.com/kubernetes-sigs/kwok/$KWOK_REF/kustomize/stage"
for u in pod/fast/pod-ready.yaml pod/fast/pod-complete.yaml \
         pod/fast/pod-delete.yaml node/fast/node-initialize.yaml \
         node/heartbeat-with-lease/node-heartbeat-with-lease.yaml; do
  # Download to a temp name first: a partial file from a failed
  # run must not count as cached forever.
  f="$(basename "$u")"
  [ -f "$f" ] || { curl -fsSL -o "$f.tmp" "$base/$u" && mv "$f.tmp" "$f"; }
done
# Verify pinned stage files (skip when KWOK_REF is overridden).
if [ "$KWOK_REF" = "156033d7df7ea0e09cea82b715fe566ea68aeeb4" ]; then
  sha256sum -c - <<'SUMS'
4d04a22c1b9dc6adcd4da90b32ce85687ba0058e15ca1eebcfa7cd64201d4148  pod-ready.yaml
86b800597419abbd7d8c43b0dfc4782643cfcfcfc8ac617f1e79e4e3a68533b2  pod-complete.yaml
a83bc287bfc7a4f1e3748e01761186128a4042e38b304195e984111ce5626cef  pod-delete.yaml
bb38f752d90248528b579a0ae8f0f660ff3428457eb5c1ebe6345c3246cc7ee5  node-initialize.yaml
9becfc93321222915bd1ec8ab103fe769afe4b23e1386bf40553deb02e332c9c  node-heartbeat-with-lease.yaml
SUMS
fi
# CRI-format fake logs (timestamp stream tag message).
printf '2026-12-14T07:00:00.000000000Z stdout F web server listening on :80\n2026-12-14T07:00:01.000000000Z stdout F GET / 200 12ms\n' \
  > "$WORK/fake-pod.log"
cat > cluster-logs.yaml <<YAML
kind: ClusterLogs
apiVersion: kwok.x-k8s.io/v1alpha1
metadata: {name: all-logs}
spec:
  logs:
  - logsFile: $WORK/fake-pod.log
    follow: true
YAML
cat > cluster-exec.yaml <<'YAML'
kind: ClusterExec
apiVersion: kwok.x-k8s.io/v1alpha1
metadata: {name: cluster-exec-local}
spec:
  execs:
  - local: {}
YAML
cat > cluster-portforward.yaml <<'YAML'
kind: ClusterPortForward
apiVersion: kwok.x-k8s.io/v1alpha1
metadata: {name: all-forwards}
spec:
  forwards:
  - ports: [80]
    target: {address: 127.0.0.1, port: 18099}
YAML
# TLS cert for the KWOK kubelet endpoint (apiserver dials https).
if [ ! -f "$WORK/certs/kwok.crt" ]; then
  cd "$WORK/certs"
  openssl genrsa -out kwok.key 2048 2>/dev/null
  openssl req -new -key kwok.key -subj "/CN=kwok-node-1" -out kwok.csr 2>/dev/null
  printf 'basicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=IP:127.0.0.1,DNS:kwok-node-1,DNS:localhost\n' > kwok-ext.cnf
  openssl x509 -req -in kwok.csr -CA ca.crt -CAkey ca.key -CAcreateserial \
    -days 365 -out kwok.crt -extfile kwok-ext.cnf 2>/dev/null
fi
"$KUBECTL" apply -f - <<'YAML'
apiVersion: v1
kind: Node
metadata:
  name: kwok-node-1
  annotations: {kwok.x-k8s.io/node: fake}
  labels: {type: kwok, kubernetes.io/hostname: kwok-node-1}
spec:
  taints:
  - {key: kwok.x-k8s.io/node, value: fake, effect: NoSchedule}
status:
  capacity: {cpu: "32", memory: 64Gi, pods: "110"}
  allocatable: {cpu: "32", memory: 64Gi, pods: "110"}
  nodeInfo: {kubeletVersion: v1.32.2, operatingSystem: linux, architecture: amd64}
YAML
# Pods need the kwok toleration to schedule onto the fake node.
if [ -f "$WORK/pids/scheduler.pid" ] && kill -0 "$(cat "$WORK/pids/scheduler.pid")" 2>/dev/null; then
  echo "kube-scheduler already running"
else
  nohup "$BIN/kube-scheduler" --kubeconfig="$KUBECONFIG" \
    --leader-elect=false > "$WORK/scheduler.log" 2>&1 &
  echo $! > "$WORK/pids/scheduler.pid"
fi
if [ -f "$WORK/pids/kwok.pid" ] && kill -0 "$(cat "$WORK/pids/kwok.pid")" 2>/dev/null; then
  echo "kwok already running"
else
nohup "$KWOK" --kubeconfig="$KUBECONFIG" \
  --manage-single-node=kwok-node-1 \
  --node-ip=127.0.0.1 --node-port=10250 --server-address=127.0.0.1:10250 \
  --tls-cert-file="$WORK/certs/kwok.crt" \
  --tls-private-key-file="$WORK/certs/kwok.key" \
  -c "$WORK/kwok-stages/node-initialize.yaml" \
  -c "$WORK/kwok-stages/node-heartbeat-with-lease.yaml" \
  -c "$WORK/kwok-stages/pod-ready.yaml" \
  -c "$WORK/kwok-stages/pod-complete.yaml" \
  -c "$WORK/kwok-stages/pod-delete.yaml" \
  -c "$WORK/kwok-stages/cluster-logs.yaml" \
  -c "$WORK/kwok-stages/cluster-exec.yaml" \
  -c "$WORK/kwok-stages/cluster-portforward.yaml" \
  > "$WORK/kwok.log" 2>&1 &
echo $! > "$WORK/pids/kwok.pid"
fi
# Poll node readiness instead of a fixed sleep.
ready=0
for i in $(seq 1 60); do
  status="$("$KUBECTL" get node kwok-node-1 \
    -o 'jsonpath={.status.conditions[?(@.type=="Ready")].status}' 2>/dev/null || true)"
  if [ "$status" = "True" ]; then ready=1; break; fi
  sleep 2
done
if [ "$ready" != 1 ]; then
  echo "kwok node did not become Ready; see $WORK/kwok.log" >&2
  exit 1
fi
# KWOK stages can clear node addresses; apiserver needs InternalIP
# to reach the kubelet endpoint for logs/exec/port-forward.
"$KUBECTL" patch node kwok-node-1 --subresource=status \
  --type=merge -p '{"status":{"addresses":[{"type":"InternalIP","address":"127.0.0.1"}]}}'
echo "KWOK e2e cluster up. KUBECONFIG=$KUBECONFIG cargo run --bin kube-oxide -- k9s -A"
echo "stop with: scripts/kwok-test.sh --stop"
