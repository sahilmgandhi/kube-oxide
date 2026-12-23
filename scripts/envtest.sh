#!/usr/bin/env bash
# Real-apiserver test without Docker/kind: etcd + kube-apiserver +
# kube-controller-manager binaries directly. Verified working
# 2026-12-14 against Kubernetes v1.32.2 (pods/deploy/svc/pulse/rbac/
# sanitize/describe/yaml, cronjob trigger, scale, label, set-image,
# restart, watch). Pods stay Pending (no kubelet), so logs/exec/
# port-forward still need a real cluster or kind.
#
# Binaries: dl.k8s.io/v1.32.2/kubernetes-server-linux-amd64.tar.gz
# (kube-apiserver, kube-controller-manager) + etcd v3.5.17 release.
# Certs must be v3 (basicConstraints/extKeyUsage) or rustls rejects
# them ("UnsupportedCertVersion" on openssl v1 defaults).
set -euo pipefail
BIN="${K8S_BIN:-$HOME/tools/k8s}"
WORK="${K8S_TEST_DIR:-$HOME/k8s-test}"
CERTS="$WORK/certs"
if [ "${1:-}" = "--stop" ]; then
  for name in cm apiserver etcd; do
    pidfile="$WORK/pids/$name.pid"
    if [ -f "$pidfile" ]; then
      kill "$(cat "$pidfile")" 2>/dev/null || true
      rm -f "$pidfile"
    fi
  done
  echo "envtest stopped"
  exit 0
fi
mkdir -p "$CERTS" "$WORK/etcd-data" "$WORK/pids"
running() { # running <name>: PID file exists and process is alive
  local pidfile="$WORK/pids/$1.pid"
  [ -f "$pidfile" ] && kill -0 "$(cat "$pidfile")" 2>/dev/null
}
certs_ok=1
for f in ca.crt ca.key apiserver.crt apiserver.key sa.key sa.pub admin.crt admin.key; do
  [ -f "$CERTS/$f" ] || certs_ok=0
done
if [ "$certs_ok" != 1 ]; then
  ( cd "$CERTS"
  openssl genrsa -out ca.key 2048 2>/dev/null
  printf 'basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n' > ca-ext.cnf
  openssl req -new -key ca.key -subj "/CN=kubernetes-ca" -out ca.csr 2>/dev/null
  openssl x509 -req -in ca.csr -signkey ca.key -days 365 -out ca.crt -extfile ca-ext.cnf 2>/dev/null
  openssl genrsa -out apiserver.key 2048 2>/dev/null
  openssl req -new -key apiserver.key -subj "/CN=kube-apiserver" -out apiserver.csr 2>/dev/null
  printf 'basicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth,clientAuth\nsubjectAltName=IP:127.0.0.1,DNS:localhost,DNS:kubernetes,DNS:kubernetes.default,DNS:kubernetes.default.svc\n' > server-ext.cnf
  openssl x509 -req -in apiserver.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -out apiserver.crt -extfile server-ext.cnf 2>/dev/null
  openssl genrsa -out sa.key 2048 2>/dev/null
  openssl rsa -in sa.key -pubout -out sa.pub 2>/dev/null
  openssl genrsa -out admin.key 2048 2>/dev/null
  openssl req -new -key admin.key -subj "/CN=admin/O=system:masters" -out admin.csr 2>/dev/null
  printf 'basicConstraints=CA:FALSE\nkeyUsage=digitalSignature\nextendedKeyUsage=clientAuth\n' > client-ext.cnf
  openssl x509 -req -in admin.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 365 -out admin.crt -extfile client-ext.cnf 2>/dev/null
  )
fi
cat > "$WORK/kubeconfig" <<KCFG
apiVersion: v1
kind: Config
clusters:
- cluster: {certificate-authority: $CERTS/ca.crt, server: https://127.0.0.1:6443}
  name: local
contexts:
- context: {cluster: local, user: admin}
  name: local
current-context: local
users:
- name: admin
  user: {client-certificate: $CERTS/admin.crt, client-key: $CERTS/admin.key}
KCFG
if ! curl -s http://127.0.0.1:2379/health | grep -q true; then
  nohup "$BIN/etcd" --data-dir="$WORK/etcd-data" \
    --listen-client-urls=http://127.0.0.1:2379 \
    --advertise-client-urls=http://127.0.0.1:2379 \
    > "$WORK/etcd.log" 2>&1 &
  echo $! > "$WORK/pids/etcd.pid"
  for i in $(seq 1 30); do
    curl -s http://127.0.0.1:2379/health | grep -q true && break
    sleep 1
    if [ "$i" = 30 ]; then echo "etcd did not become healthy; see $WORK/etcd.log" >&2; exit 1; fi
  done
fi
if curl -sk https://127.0.0.1:6443/healthz | grep -q ok; then
  echo "apiserver already up"
else
nohup "$BIN/kube-apiserver" \
  --etcd-servers=http://127.0.0.1:2379 \
  --bind-address=127.0.0.1 --secure-port=6443 \
  --tls-cert-file="$CERTS/apiserver.crt" --tls-private-key-file="$CERTS/apiserver.key" \
  --client-ca-file="$CERTS/ca.crt" \
  --service-account-key-file="$CERTS/sa.pub" \
  --service-account-signing-key-file="$CERTS/sa.key" \
  --service-account-issuer=https://kubernetes.default.svc \
  --service-cluster-ip-range=10.0.0.0/24 \
  --authorization-mode=RBAC --allow-privileged=true \
  > "$WORK/apiserver.log" 2>&1 &
echo $! > "$WORK/pids/apiserver.pid"
ready=0
for i in $(seq 1 30); do
  if curl -sk https://127.0.0.1:6443/healthz | grep -q ok; then ready=1; break; fi
  sleep 2
done
if [ "$ready" != 1 ]; then
  echo "apiserver did not become ready; see $WORK/apiserver.log" >&2
  exit 1
fi
fi
if ! running cm; then
  nohup "$BIN/kube-controller-manager" \
    --kubeconfig="$WORK/kubeconfig" \
    --service-account-private-key-file="$CERTS/sa.key" \
    --root-ca-file="$CERTS/ca.crt" --leader-elect=false \
    > "$WORK/cm.log" 2>&1 &
  echo $! > "$WORK/pids/cm.pid"
fi
echo "apiserver up. KUBECONFIG=$WORK/kubeconfig cargo run --bin kube-oxide -- k9s -A"
echo "stop with: scripts/envtest.sh --stop"
