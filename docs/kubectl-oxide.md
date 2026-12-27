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

Measured 2026-12-26 for issue #160 on an Apple M4 Max (16-core, 64 GB RAM), macOS 27.2.1 (arm64), `master` at `4693748f` (release build, LTO), against k9s v0.60.0, kubectl v1.36.1, Helm v4.3.3, and Krew v0.5.0 on the same machine. CLI numbers are hyperfine mean ± stddev / peak RSS (warmup 2-3, 8-15 runs); TUI numbers are medians of 5 runs of `scripts/benchmark.py` against a localhost mock apiserver. Local cluster numbers used k3s v1.32.2; remote numbers used a managed cluster (326 pods, 82 CRDs, 334.5 ms `/version` RTT, exec-plugin auth). Ratios travel better than absolutes.

| Metric | kubectl v1.36.1 | kubectl-oxide |
|---|---:|---:|
| Startup (`version --client`) | 19.10 ± 0.56 ms / 42.5 MiB | **3.19 ± 0.39 ms / 8.4 MiB** |
| k3s `get pods -A` | 28.26 ± 1.96 ms / 47.5 MiB | **7.76 ± 0.53 ms / 12.9 MiB** |
| k3s `get all -A` | 41.43 ± 0.72 ms / 48.5 MiB | **16.57 ± 1.49 ms / 13.5 MiB** |
| k3s `api-resources` (warm) | 22.62 ± 0.67 ms / 45.0 MiB | **4.44 ± 0.43 ms / 10.9 MiB** |
| kustomize, 500 Deployments | 378.62 ± 14.92 ms / 66.1 MiB | **34.74 ± 2.66 ms / 15.1 MiB** |
| mock 100 pods `get po -A` | 23.95 ± 0.80 ms / 44.9 MiB | **5.02 ± 0.54 ms / 12.6 MiB** |
| mock 1,000 pods `get po -A` | 60.78 ± 0.99 ms / 46.5 MiB | **10.64 ± 0.93 ms / 16.4 MiB** |
| mock 5,000 pods `get po -A` | 204.40 ± 1.83 ms / 63.6 MiB | **30.60 ± 1.84 ms / 33.6 MiB** |
| mock 10,000 pods `get po -A` | 391.47 ± 11.75 ms / 85.8 MiB | **61.59 ± 20.72 ms / 51.3 MiB** |
| mock 10,000 pods `-o wide` | 602.55 ± 7.19 ms / 88.2 MiB | **57.77 ± 1.66 ms / 54.6 MiB** |
| mock 10,000 pods `-o json` | 493.73 ± 10.78 ms / 230.1 MiB | **119.14 ± 3.43 ms / 168.1 MiB** |
| mock 10,000 pods `-o jsonpath` | 467.07 ± 3.76 ms / 173.6 MiB | **178.07 ± 4.54 ms / 380.3 MiB** (faster, more RAM) |
| remote `api-resources` (warm) | 701.60 ± 6.65 ms / 68.7 MiB | **5.07 ± 0.26 ms / 11.4 MiB** |
| remote `get pods -A` (326 pods) | 1394.36 ± 61.91 ms / 93.6 MiB | **1088.98 ± 26.57 ms / 68.6 MiB** |
| remote `get pods -A -o json` | 2549.68 ± 359.93 ms / 191.2 MiB | **1746.02 ± 421.35 ms / 142.6 MiB** |

Most of the local gap is startup and discovery: kubectl loads
its full command tree and OpenAPI machinery before doing
anything. Remote calls are dominated by the 334.5 ms RTT, so
the win there is 1.27x-1.46x; warm `api-resources` is served
from cache without re-running the exec plugin. The jsonpath
row is the honest exception on memory: it materializes a JSON
DOM, so it is faster but uses about 2.2x the RAM at 10k pods.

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
