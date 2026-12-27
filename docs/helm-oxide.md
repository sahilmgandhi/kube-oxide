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

Re-measured 2026-12-20 on the single multicall `kube-oxide`
release binary (16.3 MB) in a Linux VM (shared vCPU, x86_64;
uncommitted tree on 9626bdd), median of 9-25 runs against a
localhost mock apiserver / synthetic fixtures. VM absolutes are
not comparable to the old Apple M4 Max numbers; upstream
binaries were run on the same VM (kubectl v1.32.2, helm
v3.17.3, k9s v0.60.0), so ratios are the signal.
Chart versions: ingress-nginx 4.12.1, grafana 8.10.4,
cert-manager v1.22.0, argo-cd 10.20.12 (pulled 2026-12-20;
document counts matched upstream for all four).

| Metric | helm v3.17.3 | helm-oxide |
|---|---|---|
| Startup (`version`) | 48.8 ms / 41.9 MiB | **2.6 ms / 8.8 MiB** |
| template ingress-nginx | 70.8 ms | **22.1 ms** |
| template grafana | 73.7 ms | **28.6 ms** |
| template cert-manager | 92.6 ms | **34.6 ms** |
| template argo-cd | 390.7 ms | **373.8 ms** |
