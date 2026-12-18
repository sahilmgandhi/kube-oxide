#!/usr/bin/env bash
# Full e2e without Docker/kind: envtest apiserver (scripts/envtest.sh)
# + kube-scheduler + KWOK (kubernetes-sigs/kwok) simulating a kubelet.
# Verified 2026-12-14: pods Running, logs, exec/shell, port-forward
# all work through the real apiserver -> KWOK kubelet endpoint.
# Docker/kind cannot run in some VMs (setns blocked, no CAP_SYS_ADMIN);
# k3s/k0s/minikube-none need containerd+iptables, same wall. KWOK is
# a single static binary and needs none of that.
#
# Prereqs: ~/tools/k8s/{etcd,kube-apiserver,kube-controller-manager,
# kube-scheduler}, ~/tools/kwok, ~/tools/kubectl (see envtest.sh).
set -euo pipefail
WORK="${K8S_TEST_DIR:-$HOME/k8s-test}"
export KUBECONFIG="$WORK/kubeconfig"
bash "$(dirname "$0")/envtest.sh"
mkdir -p "$WORK/kwok-stages"
cd "$WORK/kwok-stages"
base=https://raw.githubusercontent.com/kubernetes-sigs/kwok/main/kustomize/stage
for u in pod/fast/pod-ready.yaml pod/fast/pod-complete.yaml \
         pod/fast/pod-delete.yaml node/fast/node-initialize.yaml \
         node/heartbeat-with-lease/node-heartbeat-with-lease.yaml; do
  [ -f "$(basename "$u")" ] || curl -fsSL -O "$base/$u"
done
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
"$HOME/tools/kubectl" apply -f - <<'YAML'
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
nohup "$HOME/tools/k8s/kube-scheduler" --kubeconfig="$KUBECONFIG" \
  --leader-elect=false > "$WORK/scheduler.log" 2>&1 &
nohup "$HOME/tools/kwok" --kubeconfig="$KUBECONFIG" \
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
sleep 6
# KWOK stages can clear node addresses; apiserver needs InternalIP
# to reach the kubelet endpoint for logs/exec/port-forward.
"$HOME/tools/kubectl" patch node kwok-node-1 --subresource=status \
  --type=merge -p '{"status":{"addresses":[{"type":"InternalIP","address":"127.0.0.1"}]}}'
echo "KWOK e2e cluster up. KUBECONFIG=$KUBECONFIG cargo run --bin k9s-oxide -- -A"
