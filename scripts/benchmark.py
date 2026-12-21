#!/usr/bin/env python3
"""Benchmark kube-oxide vs k9s against a mock apiserver.

Measures, for each binary:
  - version-command startup (median of N runs)
  - binary size
  - TUI time-to-first-pods-render with a 10,000-pod list
  - RSS after the pods view settles

Usage:
  cargo build --release
  # download k9s from https://github.com/derailed/k9s/releases
  python3 scripts/benchmark.py --k9s /path/to/k9s [--pods 10000] [--runs 3]

The mock apiserver serves just enough for both TUIs: /version, discovery,
namespaces, pods list/watch, metrics (404), events. No real cluster needed.
Numbers are machine-dependent; treat ratios, not absolutes, as the signal.
"""
import argparse, fcntl, json, os, pty, select, signal, statistics
import struct, subprocess, sys, tempfile, termios, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

PODS = 10000

def pod(i):
    ns = f"ns-{i % 50}"
    return {
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": f"web-{i:05d}", "namespace": ns,
                     "uid": f"uid-{i}",
                     "creationTimestamp": "2026-12-14T00:00:00Z",
                     "labels": {"app": "web"}},
        "spec": {"nodeName": "node-1",
                 "containers": [{"name": "web", "image": "nginx:1.27"}]},
        "status": {"phase": "Running", "podIP": "10.0.0.1",
                   "containerStatuses": [{"name": "web", "ready": True,
                                          "restartCount": 0}]},
    }

class Handler(BaseHTTPRequestHandler):
    pods_body = b""
    pod_items = []
    def log_message(self, *a):
        pass
    def send_json(self, obj, code=200):
        body = obj if isinstance(obj, bytes) else json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def handle_watch(self, path, qs):
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("transfer-encoding", "chunked")
        self.end_headers()
        def chunk(data):
            self.wfile.write(b"%x\r\n%s\r\n" % (len(data), data))
            self.wfile.flush()
        try:
            if qs.get("sendInitialEvents"):
                items = Handler.pod_items if path.endswith("/pods") else []
                # Batch writes so the mock itself isn't the bottleneck.
                buf = []
                for item in items:
                    buf.append(json.dumps(
                        {"type": "ADDED", "object": item}).encode() + b"\n")
                    if len(buf) >= 500:
                        chunk(b"".join(buf))
                        buf = []
                if buf:
                    chunk(b"".join(buf))
                chunk(json.dumps({"type": "BOOKMARK", "object": {
                    "apiVersion": "v1", "kind": "Pod",
                    "metadata": {"resourceVersion": "1", "annotations": {
                        "k8s.io/initial-events-end": "true"}}}}).encode()
                    + b"\n")
            time.sleep(60)
        except Exception:
            pass
    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        if length:
            self.rfile.read(length)
        if "selfsubjectaccessreviews" in self.path:
            return self.send_json({
                "apiVersion": "authorization.k8s.io/v1",
                "kind": "SelfSubjectAccessReview",
                "status": {"allowed": True},
            })
        if "selfsubjectrulesreviews" in self.path:
            return self.send_json({
                "apiVersion": "authorization.k8s.io/v1",
                "kind": "SelfSubjectRulesReview",
                "status": {"resourceRules": [
                    {"verbs": ["*"], "apiGroups": ["*"], "resources": ["*"]}],
                    "nonResourceURLs": []},
            })
        return self.send_json({"kind": "Status", "status": "Success"})
    def do_GET(self):
        u = urlparse(self.path)
        path, qs = u.path, parse_qs(u.query)
        if qs.get("watch"):
            return self.handle_watch(path, qs)
        if path == "/version":
            return self.send_json({"gitVersion": "v1.34.0-mock",
                                   "major": "1", "minor": "34"})
        if path == "/api":
            return self.send_json({"kind": "APIVersions", "versions": ["v1"]})
        if path == "/apis":
            groups = []
            for g, v in [("apps", "v1"), ("batch", "v1"),
                         ("authorization.k8s.io", "v1"),
                         ("metrics.k8s.io", "v1beta1"),
                         ("apiextensions.k8s.io", "v1")]:
                groups.append({
                    "name": g,
                    "versions": [{"groupVersion": f"{g}/{v}", "version": v}],
                    "preferredVersion": {"groupVersion": f"{g}/{v}",
                                         "version": v}})
            return self.send_json({"kind": "APIGroupList", "groups": groups})
        if path == "/api/v1":
            resources = [
                {"name": n, "namespaced": ns, "kind": k,
                 "verbs": ["get", "list", "watch"]}
                for n, ns, k in [
                    ("pods", True, "Pod"), ("namespaces", False, "Namespace"),
                    ("nodes", False, "Node"), ("services", True, "Service"),
                    ("events", True, "Event"),
                    ("configmaps", True, "ConfigMap"),
                    ("secrets", True, "Secret"),
                ]
            ]
            return self.send_json({"kind": "APIResourceList",
                                   "groupVersion": "v1",
                                   "resources": resources})
        if path.startswith("/apis/") and path.count("/") == 3:
            group = path.split("/")[2]
            known = {
                "apps": [("deployments", "Deployment"),
                         ("statefulsets", "StatefulSet"),
                         ("daemonsets", "DaemonSet"),
                         ("replicasets", "ReplicaSet")],
                "batch": [("jobs", "Job"), ("cronjobs", "CronJob")],
                "authorization.k8s.io": [
                    ("selfsubjectaccessreviews", "SelfSubjectAccessReview"),
                    ("selfsubjectrulesreviews", "SelfSubjectRulesReview")],
                "metrics.k8s.io": [("pods", "PodMetrics"),
                                   ("nodes", "NodeMetrics")],
                "apiextensions.k8s.io": [
                    ("customresourcedefinitions", "CustomResourceDefinition")],
            }
            resources = [
                {"name": n, "namespaced": True, "kind": k,
                 "verbs": ["get", "list", "watch", "create"]}
                for n, k in known.get(group, [])
            ]
            return self.send_json({
                "kind": "APIResourceList",
                "groupVersion": path[len("/apis/"):],
                "resources": resources})
        if path.startswith("/openapi") or path.startswith("/swagger"):
            return self.send_json({}, 404)
        if "metrics" in path:
            kind = "PodMetricsList" if path.endswith("/pods") else "NodeMetricsList"
            return self.send_json({
                "apiVersion": "metrics.k8s.io/v1beta1", "kind": kind,
                "metadata": {"resourceVersion": "1"}, "items": []})
        if path.endswith("/pods") and "metrics" not in path:
            return self.send_json(Handler.pods_body)
        if path.endswith("/namespaces"):
            items = [{"apiVersion": "v1", "kind": "Namespace",
                      "metadata": {"name": f"ns-{i}"},
                      "status": {"phase": "Active"}} for i in range(50)]
            return self.send_json({"apiVersion": "v1", "kind": "NamespaceList",
                                   "metadata": {"resourceVersion": "1"},
                                   "items": items})
        if path.endswith("/events"):
            return self.send_json({"apiVersion": "v1", "kind": "EventList",
                                   "metadata": {"resourceVersion": "1"},
                                   "items": []})
        # Anything else: empty list.
        return self.send_json({"apiVersion": "v1", "kind": "List",
                               "metadata": {"resourceVersion": "1"},
                               "items": []})

def kubeconfig(url):
    return f"""apiVersion: v1
kind: Config
current-context: bench
contexts:
- name: bench
  context: {{cluster: bench, user: bench, namespace: default}}
clusters:
- name: bench
  cluster: {{server: {url}}}
users:
- name: bench
  user: {{token: bench}}
"""

def rss_kb(pid):
    try:
        out = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)],
                             capture_output=True, text=True, timeout=5)
        return int(out.stdout.strip() or 0)
    except (OSError, ValueError, subprocess.SubprocessError):
        return 0

def bench_tui(binary, args, env, needle=b"web-000", timeout=30):
    """Time from spawn to needle appearing in pty output; RSS after settle."""
    pid, fd = pty.fork()
    if pid == 0:
        os.environ.update(env)
        os.environ["TERM"] = "xterm-256color"
        os.execv(binary, [binary] + args)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0))
    start = time.time()
    out = b""
    first = None
    while time.time() - start < timeout:
        r, _, _ = select.select([fd], [], [], 0.05)
        if r:
            try:
                chunk = os.read(fd, 65536)
            except OSError:
                break
            if not chunk:
                break
            out += chunk
            if first is None and needle in out:
                first = time.time() - start
                break
    time.sleep(1.0)  # settle
    rss = rss_kb(pid)
    try:
        os.kill(pid, signal.SIGKILL)
    except OSError:
        pass
    try:
        os.close(fd)
    except OSError:
        pass
    for _ in range(100):
        done, _ = os.waitpid(pid, os.WNOHANG)
        if done:
            break
        time.sleep(0.05)
    return first, rss

def bench_version(binary, runs=15):
    times = []
    for _ in range(runs):
        start = time.time()
        proc = subprocess.run([binary, "version"], capture_output=True)
        if proc.returncode != 0:
            sys.exit(f"error: {binary} version exited {proc.returncode}")
        times.append((time.time() - start) * 1000)
    return statistics.median(times)

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--k9s", required=True, help="path to k9s binary")
    ap.add_argument("--kube-oxide", default="target/release/kube-oxide")
    ap.add_argument("--pods", type=int, default=10000)
    ap.add_argument("--runs", type=int, default=3)
    args = ap.parse_args()
    if args.pods < 1 or args.runs < 1:
        ap.error("--pods and --runs must be positive")
    for label, path in [("--k9s", args.k9s), ("--kube-oxide", args.kube_oxide)]:
        if not os.access(path, os.X_OK):
            ap.error(f"{label} binary not executable: {path}")

    Handler.pod_items = [pod(i) for i in range(args.pods)]
    Handler.pods_body = json.dumps({
        "apiVersion": "v1", "kind": "PodList",
        "metadata": {"resourceVersion": "1"},
        "items": Handler.pod_items,
    }).encode()

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_address[1]}"

    with tempfile.TemporaryDirectory() as tmp:
        kc = os.path.join(tmp, "kubeconfig")
        with open(kc, "w") as f:
            f.write(kubeconfig(url))
        env = {"KUBECONFIG": kc, "HOME": tmp,
               "XDG_CONFIG_HOME": tmp, "XDG_DATA_HOME": tmp,
               # Mock apiserver is local; never proxy it.
               "http_proxy": "", "https_proxy": "", "all_proxy": "",
               "HTTP_PROXY": "", "HTTPS_PROXY": "", "ALL_PROXY": "",
               "NO_PROXY": "127.0.0.1,localhost"}

        results = {}
        for name, binary, tui_args in [
            ("k9s", os.path.abspath(args.k9s), ["-A", "-c", "pods", "--splashless"]),
            ("kube-oxide", os.path.abspath(args.kube_oxide),
             ["-A", "-c", "pods", "--splashless"]),
        ]:
            version_ms = bench_version(binary)
            renders, rsss = [], []
            for _ in range(args.runs):
                first, rss = bench_tui(binary, tui_args, env)
                if first is not None:
                    renders.append(first * 1000)
                if rss:
                    rsss.append(rss / 1024)
            results[name] = {
                "size_mb": os.path.getsize(binary) / 1e6,
                "version_ms": version_ms,
                "render_ms": statistics.median(renders) if renders else None,
                "rss_mb": statistics.median(rsss) if rsss else None,
            }
            print(name, results[name], file=sys.stderr)

    print(f"\n| Metric ({args.pods} pods, mock apiserver) | k9s | kube-oxide |")
    print("|---|---|---|")
    def row(label, key, fmt):
        k, o = results["k9s"][key], results["kube-oxide"][key]
        ks = fmt.format(k) if k is not None else "n/a"
        os_ = fmt.format(o) if o is not None else "n/a"
        print(f"| {label} | {ks} | {os_} |")
    row("Binary size", "size_mb", "{:.1f} MB")
    row("`version` startup (median)", "version_ms", "{:.1f} ms")
    row("TUI first pods render (median)", "render_ms", "{:.0f} ms")
    row("RSS after settle (median)", "rss_mb", "{:.0f} MB")

if __name__ == "__main__":
    main()
