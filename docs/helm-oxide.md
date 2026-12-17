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
```

Values merge from chart defaults, `--values` files, and `--set` /
`--set-string`. Releases are stored as Helm v3 Secrets, so
`helm-oxide list` sees releases installed by real Helm and vice
versa. CRDs install first; test hooks are skipped on install,
pre/post hooks run in order. `.Files.Get` reads chart files.

Verified rendering real charts: ingress-nginx, prometheus, grafana,
cert-manager, argo-cd, external-secrets. Known gaps: `--wait`,
hook completion waiting, dict aliasing in templates, `lookup`.
