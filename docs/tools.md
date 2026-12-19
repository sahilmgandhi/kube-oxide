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

(master 2648198, Apple M4 Max, macOS arm64, hyperfine 2.0)
Measured on the pre-multicall per-tool builds; the single
`kube-oxide` binary has not been re-measured yet, so treat
these as indicative, not current.

| Command | Mean | RSS |
|---|---|---|
| ctx (20 contexts) | 4.0 ms | 8.0 MiB |
| kubecm merge (5 files) | 5.1 ms | 7.8 MiB |
| capacity (5 nodes, 1k pods) | 13.5 ms | 28.6 MiB |
| popeye -A (1k pods) | 14.0 ms | 28.7 MiB |
| conform (1 Deployment) | offline, no cluster (#41) | — |
