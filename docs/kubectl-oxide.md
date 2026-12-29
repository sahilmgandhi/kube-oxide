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

Measured 2026-12-29 for issue #171 on an Apple M4 Max (16-core, 64 GB RAM), macOS 27.2.1 (arm64), `master` at `b7a117d7` (`1.6.0`, release build, LTO), against kubectl v1.36.1 (`kustomize` v5.8.1) on the same machine. CLI numbers are hyperfine mean ± stddev / peak RSS (warmup 2-3, 8-15 runs); local cluster numbers used k3s v1.32.2; remote rows (`*`) are from 2026-12-26 (`4693748f`, #160) against a managed cluster (326 pods, 82 CRDs, 334.5 ms `/version` RTT, exec-plugin auth). Ratios travel better than absolutes.

| Metric | kubectl v1.36.1 | kubectl-oxide |
|---|---:|---:|
| Startup (`version --client`) | 20.25 ± 0.66 ms / 42.7 MiB | **3.93 ± 0.21 ms / 8.4 MiB** |
| k3s `get pods -A` | 36.69 ± 5.53 ms / 47.0 MiB | **8.67 ± 0.27 ms / 12.9 MiB** |
| k3s `get all -A` | 50.79 ± 6.72 ms / 48.2 MiB | **18.56 ± 1.78 ms / 13.3 MiB** |
| k3s `api-resources` (warm / cold) | 47.71 / 40.83 ms / 46.0 MiB | **6.16 / 10.24 ms / 10.8 MiB** |
| kustomize, 500 Deployments | 291.10 ± 4.88 ms / 63.2 MiB | **36.80 ± 1.96 ms / 14.6 MiB** |
| mock 100 pods `get po -A` | 24.99 ± 0.91 ms / 44.7 MiB | **5.65 ± 1.60 ms / 12.5 MiB** |
| mock 1,000 pods `get po -A` | 59.34 ± 1.32 ms / 46.6 MiB | **9.76 ± 0.71 ms / 16.0 MiB** |
| mock 5,000 pods `get po -A` | 210.30 ± 2.54 ms / 64.5 MiB | **30.13 ± 0.90 ms / 31.8 MiB** |
| mock 10,000 pods `get po -A` | 396.42 ± 6.88 ms / 88.2 MiB | **54.46 ± 0.99 ms / 49.2 MiB** |
| mock 10,000 pods `-o wide` | 617.76 ± 11.18 ms / 90.8 MiB | **58.29 ± 1.25 ms / 52.7 MiB** |
| mock 10,000 pods `-o json` | 492.95 ± 28.16 ms / 199.2 MiB | **88.77 ± 4.91 ms / 164.3 MiB** |
| mock 10,000 pods `-o jsonpath` | 457.81 ± 5.45 ms / 169.3 MiB | **93.82 ± 3.73 ms / 172.8 MiB** |
| remote `api-resources` (warm)* | 701.60 ± 6.65 ms / 68.7 MiB | **5.07 ± 0.26 ms / 11.4 MiB** |
| remote `get pods -A` (326 pods)* | 1394.36 ± 61.91 ms / 93.6 MiB | **1088.98 ± 26.57 ms / 68.6 MiB** |
| remote `get pods -A -o json`* | 2549.68 ± 359.93 ms / 191.2 MiB | **1746.02 ± 421.35 ms / 142.6 MiB** |

Most of the local gap is startup and discovery: kubectl loads
its full command tree and OpenAPI machinery before doing
anything. Remote calls are dominated by the 334.5 ms RTT, so
the win there is 1.27x-1.46x; warm `api-resources` is served
from cache without re-running the exec plugin. Borrowed
jsonpath evaluation in 1.6.0 cut 10k-pod `-o jsonpath` peak
RAM by 55% (380.3 MiB -> 172.8 MiB, now at parity with
kubectl while running 4.9x faster).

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
