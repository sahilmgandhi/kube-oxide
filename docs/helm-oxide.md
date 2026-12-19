# helm-oxide

`helm-oxide` (`h-o`) is a Rust port of Helm: template, lint, show,
install, upgrade, uninstall, list, history, status, get, rollback,
repo add/list/update/remove, search repo/hub, package, pull, create,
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
`--set-string`. Releases are stored as Helm v3 Secrets, so
`helm-oxide list` sees releases installed by real Helm and vice
versa. CRDs install first; test hooks are skipped on install,
pre/post hooks run in order and wait
(install/upgrade/uninstall/rollback; `--no-hooks` skips them). `.Files.Get` reads chart files.

Rendered in testing: ingress-nginx, prometheus, grafana,
cert-manager, argo-cd, external-secrets — but the template engine
is a subset, so diff `helm-oxide template` against upstream Helm
for your chart before trusting it, and treat release mutations as
experimental (see the maturity tiers in the README). Cluster
`lookup` resolves live on install/upgrade and
`template --dry-run=server`, and returns `{}` offline, like Helm.
`.helmignore` is honored on chart load and `package`. OCI charts (`oci://host/repo/chart[:tag]`, `--version`,
`--plain-http`, `--username`/`--password` or stored
`helm registry login` credentials) pull via the registry HTTP API
with anonymous token flow and layer digest verification.

Chart repository index and chart downloads refuse hosts that
resolve to private/loopback addresses by default (DNS-rebinding /
SSRF guard). For a legitimate private repository, opt in with
`KUBE_OXIDE_HELM_ALLOW_PRIVATE_REPOS=1`; that covers the repo/chart
URL itself, while redirects to a different origin stay vetted.

## Benchmarks

(master 2648198, Apple M4 Max, macOS arm64, hyperfine 2.0)
Measured on the pre-multicall per-tool builds; the single
`kube-oxide` binary has not been re-measured yet, so treat
these as indicative, not current.

| Metric | helm v4.3.3 | helm-oxide |
|---|---|---|
| Startup | 32.2 ms | **6.8 ms (4.7x faster)** |
| template metrics-server | 38.6 ms | **16.1 ms** |
| template ingress-nginx | 51.3 ms | **18.1 ms (2.8x faster)** |
| template argo-cd | 107.2 ms | **87.0 ms (1.23x faster)** |
| `list -A` EKS (4 releases) | 1.982 s | **1.934 s** |

Re-measured Dec 18, 2026 (Linux VM, interleaved median of 25,
helm v3.17.3, ingress-nginx chart 4.12.1, grafana 8.10.4) after
removing per-lookup/per-include deep clones of the root context:
ingress-nginx **12.9 ms** vs helm 71.0 ms (was 286 ms median on
the same VM before the fix), grafana **22.3 ms** vs 69.4 ms.
