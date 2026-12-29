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

Measured 2026-12-29 for issue #171 on an Apple M4 Max (16-core, 64 GB RAM), macOS 27.2.1 (arm64), `master` at `b7a117d7` (`1.6.0`, release build, LTO), against Helm v4.3.3 on the same machine. CLI numbers are hyperfine mean ± stddev / peak RSS (warmup 2-3, 6-15 runs). Ratios travel better than absolutes.

Live operations used local k3s v1.32.2 with 10 installed releases.

| Metric | Helm v4.3.3 | helm-oxide |
|---|---:|---:|
| Startup (`version`) | 22.77 ± 0.68 ms / 44.9 MiB | **6.20 ± 0.25 ms / 14.5 MiB** |
| k3s `list -A` (10 releases) | 26.96 ± 0.89 ms / 47.7 MiB | **10.58 ± 0.36 ms / 18.5 MiB** |
| k3s `status` | 29.42 ± 0.52 ms / 50.0 MiB | **10.98 ± 1.15 ms / 18.3 MiB** |
| k3s `history` (4 revisions) | 27.00 ± 0.66 ms / 47.3 MiB | **12.73 ± 4.58 ms / 18.3 MiB** |
| k3s install + uninstall | 95.12 ± 2.66 ms / 62.0 MiB | **38.16 ± 1.50 ms / 20.6 MiB** |
| `lint` ingress-nginx | 56.38 ± 4.61 ms / 49.8 MiB | **20.56 ± 0.72 ms / 20.2 MiB** |
| `show all` ingress-nginx | 31.84 ± 0.54 ms / 45.9 MiB | **18.03 ± 1.77 ms / 16.1 MiB** |
| `search repo nginx` (7 repos) | 373.07 ± 30.10 ms / 189.9 MiB | **321.96 ± 3.76 ms / 102.2 MiB** |
| `repo list` | 24.34 ± 0.59 ms / 44.8 MiB | **8.45 ± 2.63 ms / 15.0 MiB** |

`template` on unpacked chart directories (`.tgz` input adds
roughly 8-43 ms here because archives are unpacked to disk;
upstream untars in memory):

| Chart | Helm v4.3.3 | helm-oxide |
|---|---:|---:|
| metrics-server 3.14.0 | 29.56 ± 0.80 ms / 47.1 MiB | **10.49 ± 0.54 ms / 17.3 MiB** |
| kube-state-metrics 9.2.0 | 32.67 ± 0.97 ms / 46.7 MiB | **12.63 ± 1.32 ms / 18.5 MiB** |
| cert-manager v1.22.0 | 50.57 ± 9.94 ms / 53.9 MiB | **19.73 ± 0.99 ms / 26.3 MiB** |
| ingress-nginx 4.15.1 | 36.86 ± 0.57 ms / 48.1 MiB | **20.86 ± 0.91 ms / 20.2 MiB** |
| vault 0.35.0 | 34.76 ± 1.68 ms / 47.7 MiB | **24.18 ± 0.56 ms / 21.0 MiB** |
| traefik 43.4.0 | 42.41 ± 0.91 ms / 52.5 MiB | **29.29 ± 0.90 ms / 39.7 MiB** |
| argo-cd 10.20.14 | 105.24 ± 1.15 ms / 87.4 MiB | 126.13 ± 1.67 ms / 41.9 MiB |

Honest tradeoff: small, medium, and vault/cert-manager charts
render 1.4x-2.8x faster with half the RAM, while giant umbrella
charts still trail Go `text/template` slightly (argo-cd cut from
256.5 ms to 126.1 ms in 1.6.0, now 0.83x at 2.1x less RAM;
`kube-prometheus-stack` hit a `mustRegexReplaceAllLiteral`
dispatch-guard regression on `b7a117d7`, tracked in #170). Diff
template output against upstream Helm for your charts either way.
