# Extra tools

In the `kubectl-oxide` binary (`ko-ctl <tool>`), with `helm-oxide`
(`h-o`) and `krew-oxide` (`k-o`) as their own binaries:

- `stern <query>` — multi-pod log tail with colored prefixes
- `tree <type>/<name>` — ownership hierarchy
- `capacity` — requests/limits per node vs allocatable
- `ctx` / `ns` — context and namespace switching
- `popeye` — cluster lint (requests, probes, unpinned images)
- `conform <files>` — manifest validation against the cluster's OpenAPI schema
- `kubecm merge <files...>` — merge kubeconfigs
- `--color` — kubecolor-style status coloring on `get`
- `helm` — template/lint/show/install/upgrade/uninstall/list/history/
  status/get/rollback/repo/search/package; releases are Helm-compatible
  Secrets; repo charts render in testing (ingress-nginx, prometheus,
  grafana, cert-manager, argo-cd — diff against upstream Helm)
- `krew` — update/search/info/list/install/uninstall/upgrade,
  index add/list/remove; sha256-verified plugin installs

Known gaps are tracked in [../KUBECTL_PARITY.md](../KUBECTL_PARITY.md).
