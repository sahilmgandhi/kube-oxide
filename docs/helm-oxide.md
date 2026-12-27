# helm-oxide

`helm-oxide` (`h-o`) is a Rust port of Helm: template, lint, show,
install, upgrade, uninstall, list, history, status, get, rollback,
repo add/list/update/remove, search repo/hub, package, pull, push, create,
dependency list/update/build, registry login/logout, plugin, verify,
test, env, completion, version. Installed plugins run as
`helm-oxide <plugin> [args...]` (args passed through verbatim,
exit code propagated; builtins shadow plugin names), and
`plugin install` accepts a directory, git URL, tarball, or zip
archive. `registry login`/`logout` accept `--insecure`,
`--ca-file`, `--cert-file`, and `--key-file` for private
registries. `dependency update`/`build` accept `--username`/
`--password`, `--skip-refresh` (use the cached repository
index), and `--verify`/`--keyring` (chart provenance check).

```sh
helm-oxide repo add ingress-nginx https://kubernetes.github.io/ingress-nginx
helm-oxide template rel ingress-nginx/ingress-nginx
helm-oxide install rel ./chart -n my-ns --create-namespace
helm-oxide upgrade rel ./chart --set image.tag=v2
helm-oxide rollback rel 1
helm-oxide pull oci://registry-1.docker.io/bitnamicharts/redis --version 20.0.0
helm-oxide template rel oci://registry-1.docker.io/bitnamicharts/redis:20.0.0
```

Values merge from chart defaults, `--values` files, and `--set` /
`--set-string`. A plain `upgrade` with no new values keeps the
previous release's values; `--reuse-values` also keeps the old
chart defaults, `--reset-then-reuse-values` takes the new ones.
Releases are stored as Helm v3 Secrets by default
(`HELM_DRIVER=configmap|memory|sql` also work; `sql` is
Postgres via `HELM_DRIVER_SQL_CONNECTION_STRING`, upstream
`releases_v1` schema, default build only — not FIPS), so
`helm-oxide list` sees releases installed by real Helm and vice
versa. Install/upgrade/rollback record `pending-*` revisions
before applying and `failed` on error; history is pruned to
`--history-max` (default 10, `HELM_MAX_HISTORY` overrides). CRDs install first; test hooks are skipped on install,
pre/post hooks run in order and wait
(install/upgrade/uninstall/rollback; `--no-hooks` skips them). `.Files.Get` reads chart files.

Rendered in testing: ingress-nginx, prometheus, grafana,
cert-manager, argo-cd, external-secrets — but the template engine
is a subset, so diff `helm-oxide template` against upstream Helm
for your chart before trusting it, and treat release mutations as
experimental (see the maturity tiers in the README). Cluster
`lookup` resolves live on install/upgrade and
`template --dry-run=server`, and returns `{}` offline, like Helm.
Live operations also populate `.Capabilities` from cluster
discovery (real KubeVersion, every GroupVersion and
GroupVersion/Kind incl. CRDs), install root+subchart CRDs
before rendering on fresh installs, and enforce Chart.yaml
`kubeVersion`. Repo chart `--version`/`--devel`/`--verify`
and repositories.yaml TLS/`pass_credentials_all` are honored;
OCI pulls honor Docker/Helm registry config incl.
`credsStore`/`credHelpers`, `docker.io` normalization, TLS
flags, and SemVer `--version` constraints, and `helm push`
uploads chart archives to OCI registries.
`.helmignore` is honored on chart load and `package`, with one
deliberate deviation from upstream Helm: negation is
gitignore-style last-match-wins (`*.key` then `!keep.key`
re-includes `keep.key`), where upstream's first-match
whitelist semantics make that form keep nothing and a lone
`!templates/keep.yaml` package only that file. Here a lone
`!pattern` re-includes matches and ignores nothing else.
`**` patterns are rejected, like upstream. OCI charts (`oci://host/repo/chart[:tag]`, `--version`,
`--plain-http`, `--username`/`--password` or stored
`helm registry login` credentials) pull via the registry HTTP API
with anonymous token flow and layer digest verification.

Chart repository index and chart downloads refuse hosts that
resolve to private/loopback addresses by default (DNS-rebinding /
SSRF guard). For a legitimate private repository, opt in with
`KUBE_OXIDE_HELM_ALLOW_PRIVATE_REPOS=1`; that covers the repo/chart
URL itself, while redirects to a different origin stay vetted.

## Benchmarks

Measured 2026-12-26 for issue #160 on an Apple M4 Max (16-core, 64 GB RAM), macOS 27.2.1 (arm64), `master` at `4693748f` (release build, LTO), against k9s v0.60.0, kubectl v1.36.1, Helm v4.3.3, and Krew v0.5.0 on the same machine. CLI numbers are hyperfine mean ± stddev / peak RSS (warmup 2-3, 8-15 runs); TUI numbers are medians of 5 runs of `scripts/benchmark.py` against a localhost mock apiserver. Local cluster numbers used k3s v1.32.2; remote numbers used a managed cluster (326 pods, 82 CRDs, 334.5 ms `/version` RTT, exec-plugin auth). Ratios travel better than absolutes.

Live operations used local k3s with 10 installed releases.

| Metric | Helm v4.3.3 | helm-oxide |
|---|---:|---:|
| Startup (`version`) | 21.29 ± 0.69 ms / 44.7 MiB | **6.15 ± 0.39 ms / 14.5 MiB** |
| k3s `list -A` (10 releases) | 37.59 ± 1.41 ms / 47.6 MiB | **13.70 ± 1.14 ms / 18.6 MiB** |
| k3s `status` | 42.11 ± 2.18 ms / 50.9 MiB | **13.61 ± 2.28 ms / 18.3 MiB** |
| k3s `history` (4 revisions) | 36.76 ± 0.90 ms / 47.5 MiB | **13.50 ± 0.25 ms / 18.4 MiB** |
| k3s install + uninstall | 148.29 ± 2.34 ms / 63.6 MiB | **65.07 ± 8.49 ms / 20.5 MiB** |
| `lint` ingress-nginx | 71.40 ± 3.06 ms / 49.8 MiB | **30.34 ± 0.43 ms / 20.5 MiB** |
| `search repo nginx` (7 repos) | 473.86 ± 2.46 ms / 193.0 MiB | **339.54 ± 2.55 ms / 65.7 MiB** |
| `repo list` | 29.85 ± 0.65 ms / 44.8 MiB | **8.77 ± 0.42 ms / 14.9 MiB** |

`template` on unpacked chart directories (`.tgz` input adds
roughly 15-60 ms here because archives are unpacked to disk;
upstream untars in memory):

| Chart | Helm v4.3.3 | helm-oxide |
|---|---:|---:|
| metrics-server 3.14.0 | 37.36 ± 0.88 ms / 46.8 MiB | **12.58 ± 0.94 ms / 17.1 MiB** |
| kube-state-metrics 9.2.0 | 38.87 ± 1.14 ms / 47.1 MiB | **14.60 ± 0.39 ms / 18.6 MiB** |
| cert-manager v1.22.0 | 64.27 ± 7.67 ms / 54.2 MiB | **33.04 ± 0.79 ms / 27.2 MiB** |
| ingress-nginx 4.15.1 | 47.71 ± 0.74 ms / 47.8 MiB | **29.20 ± 0.83 ms / 20.6 MiB** |
| traefik 43.4.0 | 58.32 ± 1.11 ms / 52.7 MiB | **42.90 ± 0.66 ms / 41.8 MiB** |
| vault 0.35.0 | 44.46 ± 0.76 ms / 48.2 MiB | 47.41 ± 4.36 ms / 21.4 MiB |
| argo-cd 10.20.14 | 138.88 ± 1.82 ms / 87.7 MiB | 256.53 ± 9.87 ms / 42.9 MiB |
| kube-prometheus-stack 96.11.0 | 133.99 ± 2.17 ms / 89.3 MiB | 993.64 ± 30.64 ms / 122.2 MiB |

Honest tradeoff: small and medium charts render faster with
much less RAM, but giant umbrella charts are slower than Go
`text/template` today (argo-cd 0.54x, kube-prometheus-stack
0.13x). Diff template output against upstream Helm for your
charts either way.
