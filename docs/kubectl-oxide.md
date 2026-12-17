# kubectl-oxide

## kubectl-oxide

The repo also builds `kubectl-oxide`, a Rust port of kubectl
(also reachable as `kubectl-oxide`). The full command surface works:
get/describe/explain/top/events/auth, create/apply (client-side
three-way and server-side)/delete/patch/scale/rollout/set/expose/
run/autoscale/wait/diff/edit, logs/exec/attach/port-forward/cp/
debug/proxy, cordon/drain/taint, config, completion, kustomize
(patches, generators, replacements, components).
[KUBECTL_PARITY.md](KUBECTL_PARITY.md) tracks the remaining gaps.
It is differential-tested against real kubectl on a real apiserver.

### kubectl benchmarks

Against kubectl v1.32.2 on the same cluster (real apiserver,
medians of 7 runs, 2026-12-15):

| Metric | kubectl | kubectl-oxide |
|---|---|---|
| Binary size | 56 MB | **8.8 MB** |
| `version --client` | ~59 ms | **~2.6 ms** |
| `get po -A` | ~75 ms | **~13 ms** |

Most of the gap is startup: kubectl loads its full command tree,
OpenAPI machinery, and plugin discovery before doing anything.
The `get` number includes the apiserver round trip for both.

Extra tools in the same binary: `stern` (multi-pod log tail),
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
