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

Re-measured 2026-12-20 on the single multicall `kube-oxide`
release binary (16.3 MB) in a Linux VM (shared vCPU, x86_64;
uncommitted tree on 9626bdd), median of 9-25 runs against a
localhost mock apiserver / synthetic fixtures. VM absolutes are
not comparable to the old Apple M4 Max numbers; upstream
binaries were run on the same VM (kubectl v1.32.2, helm
v3.17.3, k9s v0.60.0), so ratios are the signal.

| Metric | kubectl v1.32.2 | kubectl-oxide |
|---|---|---|
| Startup (`version --client`) | 57.8 ms / 42.4 MiB | **2.4 ms / 8.8 MiB** |
| `get po -A` 100 pods (mock) | 68.6 ms | **7.2 ms** |
| `get po -A` 1k pods (mock) | 103.1 ms | **16.7 ms** |
| `get po -A` 10k pods (mock) | 577.2 ms / 80.4 MiB | **127.9 ms / 19.1 MiB** |
| `get po -A -o json` 10k pods (mock) | 1943.5 ms / 180.3 MiB | **738.4 ms / 235.9 MiB** (faster, more RAM) |
| `kustomize` 50 resources | 67.7 ms | **4.2 ms** |

Most of the gap is startup: kubectl loads its full command tree,
OpenAPI machinery, and plugin discovery before doing anything.
The `get` numbers include the mock apiserver round trip for
both; a real cluster adds network latency to both sides.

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
