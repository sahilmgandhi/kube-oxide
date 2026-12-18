# helm-oxide

`helm-oxide` (`h-o`) is a Rust port of Helm: template, lint, show,
install, upgrade, uninstall, list, history, status, get, rollback,
repo add/list/update/remove, search, package, version.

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
pre/post hooks run in order. `.Files.Get` reads chart files.

Rendered in testing: ingress-nginx, prometheus, grafana,
cert-manager, argo-cd, external-secrets — but the template engine
is a subset, so diff `helm-oxide template` against upstream Helm
for your chart before trusting it, and treat release mutations as
experimental (see the maturity tiers in the README). Known gaps:
hook completion waiting, cluster
`lookup`. OCI charts (`oci://host/repo/chart[:tag]`, `--version`,
`--plain-http`, `--username`/`--password` or stored
`helm registry login` credentials) pull via the registry HTTP API
with anonymous token flow and layer digest verification.

## Benchmarks

(v0.2.0, Apple M4 Max, macOS arm64, hyperfine 2.0)

| Metric | helm v4.3.3 | helm-oxide |
|---|---|---|
| Binary size | 63.40 MB | **8.14 MB** |
| Startup | 32.2 ms (44.8 MiB) | **7.7 ms (8.2 MiB)** |
| template metrics-server | 38.6 ms | **16.1 ms** |
| template ingress-nginx | **49.7 ms** | 93.4 ms |
