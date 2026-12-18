# kubectl-oxide

`kubectl-oxide` (`ko-ctl`) is a Rust port of kubectl. The full command surface works:
get/describe/explain/top/events/auth, create/apply (client-side
three-way and server-side)/delete/patch/scale/rollout/set/expose/
run/autoscale/wait/diff/edit, logs/exec/attach/port-forward/cp/
debug/proxy, cordon/drain/taint, config, completion, kustomize
(patches, generators, replacements, components).
[KUBECTL_PARITY.md](../KUBECTL_PARITY.md) tracks the remaining gaps.
It is differential-tested against real kubectl on a real apiserver.

### kubectl benchmarks

Against kubectl v1.32.2 on the same cluster (real apiserver,
medians of 7 runs, 2026-12-15):

| Metric | kubectl | kubectl-oxide |
|---|---|---|
| Binary size | 56.98 MB | **8.14 MB** |
| Startup | 29.5 ms (42.2 MiB) | **6.5 ms (7.0 MiB)** |
| `get po -A` 100 pods | 23.1 ms | **5.6 ms** |
| `get po -A` 1k pods | 23.3 ms | **19.3 ms** |
| `get po -A` 10k pods | **45.0 ms (61 MiB)** | 159.4 ms (187.7 MiB) |
| `get -o json` 10k pods | 493.5 ms | **150.7 ms** |
| `kustomize` 50 resources | 45.4 ms | **9.0 ms** |

(v0.2.0, Apple M4 Max, macOS arm64, hyperfine 2.0, localhost mock; 10k table crossover is the missing
server-side Table/gzip path, tracked as #9.)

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
