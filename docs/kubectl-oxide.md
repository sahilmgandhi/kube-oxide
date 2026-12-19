# kubectl-oxide

`kubectl-oxide` (`ko-ctl`) is a Rust port of kubectl. The full command surface works:
get/describe/explain/top/events/auth/api-resources/api-versions/
cluster-info/version, create/apply (client-side three-way and
server-side)/delete/edit/patch/replace/scale/rollout/set/expose/run/
autoscale/wait/diff/label/annotate, logs/exec/attach/port-forward/cp/
debug/proxy, cordon/uncordon/drain/taint/certificate, config,
completion, alpha, kustomize
(patches, generators, replacements, components).
Known gaps are listed in the [README](../README.md).
It is differential-tested against real kubectl on a real apiserver.

### kubectl benchmarks

Master (2648198), Apple M4 Max, macOS arm64,
hyperfine 2.0, against kubectl v1.32.2:
Measured on the pre-multicall per-tool builds; the single
`kube-oxide` binary has not been re-measured yet, so treat
these as indicative, not current.

| Metric | kubectl | kubectl-oxide |
|---|---|---|
| Startup | 29.5 ms | **8.8 ms (3.4x faster)** |
| `get po -A` 100 pods | 23.1 ms | **5.6 ms** |
| `get po -A` 1k pods | 23.3 ms | **19.3 ms** |
| `get po -A` 10k pods (localhost, as=Table + gzip) | 403.1 ms / 97.7 MiB | **45.8 ms / 43.0 MiB (8.8x faster, 2.3x less RAM)** |
| `get po -A` EKS (61 pods) | 680.2 ms | **666.5 ms** |
| `get -o json` 10k pods | 493.5 ms | **150.7 ms** |
| `kustomize` 50 resources | 45.4 ms | **9.0 ms** |

Most of the gap is startup: kubectl loads its full command tree,
OpenAPI machinery, and plugin discovery before doing anything.
The `get` number includes the apiserver round trip for both.

Extra tools as subcommands: `stern` (multi-pod log tail),
`tree` (ownership hierarchy), `capacity` (requests/limits per
node), `ctx`/`ns` (context/namespace switching), `popeye`
(cluster lint), `conform` (manifest validation), `kubecm merge`,
and `--color` output. `helm` (template/install/upgrade/
uninstall/list/history/rollback/status/get/repo/search/lint/
package, releases stored as Helm-compatible Secrets) and `krew`
(update/search/info/list/install/uninstall/upgrade with checksum
verification) are in there too.

Safety follows kubectl's defaults: `delete <type>` with no name
or selector refuses instead of deleting everything, server-side
apply only forces conflicts with `--force-conflicts`, kustomize
refuses to read files outside the kustomization root, and `proxy`
only accepts localhost Host headers.
