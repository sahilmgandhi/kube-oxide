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

Measured 2026-12-29 for issue #171 on an Apple M4 Max (16-core, 64 GB RAM), macOS 27.2.1 (arm64), `master` at `b7a117d7` (`1.6.0`, release build, LTO). CLI numbers are hyperfine mean ± stddev / peak RSS (warmup 2-3, 10-15 runs). Ratios travel better than absolutes.

Local k3s v1.32.2 unless noted.

| Command | Mean ± SD | Peak RSS |
|---|---:|---:|
| `ctx` (list contexts) | 3.99 ± 0.43 ms | 9.3 MiB |
| `ns` (list namespaces) | 7.18 ± 0.39 ms | 12.8 MiB |
| `tree deployment/coredns` | 34.60 ± 4.72 ms | 16.8 MiB |
| `capacity` (node allocation) | 8.65 ± 0.30 ms | 13.6 MiB |
| `popeye` (cluster lint) | 10.98 ± 0.54 ms | 13.8 MiB |
| `conform` (offline YAML) | 5.55 ± 0.25 ms | 11.5 MiB |
