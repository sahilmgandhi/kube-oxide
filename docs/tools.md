# Extra tools

Via `kubectl-oxide` (`ko-ctl <tool>`, or `kube-oxide kubectl <tool>`),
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

Re-measured 2026-12-20 on the single multicall `kube-oxide`
release binary (16.3 MB) in a Linux VM (shared vCPU, x86_64;
uncommitted tree on 9626bdd), median of 9-25 runs against a
localhost mock apiserver / synthetic fixtures. VM absolutes are
not comparable to the old Apple M4 Max numbers; upstream
binaries were run on the same VM (kubectl v1.32.2, helm
v3.17.3, k9s v0.60.0), so ratios are the signal.

| Command | Median | RSS |
|---|---|---|
| ctx (20 contexts) | 3.4 ms | 7.3 MiB |
| kubecm merge (5 files) | 4.9 ms | — |
| capacity (5 nodes, 1k pods, mock) | 42.6 ms | 24.6 MiB |
| popeye -A (1k pods, mock) | 58.4 ms | 24.4 MiB |
| conform (1 Deployment, offline) | 8.0 ms | 9.7 MiB |
