# Extra tools

Via `kubectl-oxide` (`ko-ctl <tool>`),
in the same single `kube-oxide` binary as `helm-oxide` (`h-o`) and
`krew-oxide` (`k-o`) — those names are symlinks to it:

- `stern <query>` — multi-pod log tail with colored prefixes
- `tree <type>/<name>` — ownership hierarchy
- `capacity` — requests/limits per node vs allocatable
- `ctx` / `ns` — context and namespace switching
- `popeye` — cluster lint (requests, probes, unpinned images)
- `conform <files>` — manifest validation, offline by default;
  `--live` validates against the cluster's OpenAPI schema
- `kubecm merge <files...>` — merge kubeconfigs
- `--color` — kubecolor-style status coloring on `get`
- `helm` — template/lint/show/install/upgrade/uninstall/list/history/
  status/get/rollback/repo/search/package/pull/create/dependency/
  registry/plugin/verify/test;
  releases are Helm-compatible
  Secrets; repo charts render in testing (ingress-nginx, prometheus,
  grafana, cert-manager, argo-cd — diff against upstream Helm)
- `krew` — update/search/info/list/install/uninstall/upgrade,
  index add/list/remove; sha256-verified plugin installs

Known gaps are listed in the [README](../README.md).

## Benchmarks

Measured 2026-12-26 for issue #160 on an Apple M4 Max (16-core, 64 GB RAM), macOS 27.2.1 (arm64), `master` at `4693748f` (release build, LTO), against k9s v0.60.0, kubectl v1.36.1, Helm v4.3.3, and Krew v0.5.0 on the same machine. CLI numbers are hyperfine mean ± stddev / peak RSS (warmup 2-3, 8-15 runs); TUI numbers are medians of 5 runs of `scripts/benchmark.py` against a localhost mock apiserver. Local cluster numbers used k3s v1.32.2; remote numbers used a managed cluster (326 pods, 82 CRDs, 334.5 ms `/version` RTT, exec-plugin auth). Ratios travel better than absolutes.

Local k3s unless noted.

| Command | Mean ± SD | Peak RSS |
|---|---:|---:|
| `ctx` (list contexts) | 3.68 ± 0.51 ms | 9.3 MiB |
| `ns` (list namespaces) | 8.61 ± 2.12 ms | 12.8 MiB |
| `tree deployment/coredns` | 35.26 ± 1.04 ms | 14.8 MiB |
| `capacity` (node allocation) | 8.97 ± 1.21 ms | 13.6 MiB |
| `popeye` (cluster lint) | 16.26 ± 3.94 ms | 13.8 MiB |
| `conform` (offline YAML) | 4.66 ± 0.38 ms | 11.6 MiB |
