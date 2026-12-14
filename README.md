# kube-oxide

A kubectl alternative written in Rust — a port of
[k9s](https://github.com/derailed/k9s) for blazing-fast cluster management
in your terminal.

> Status: broad parity. Generic resource engine + watch, shell/attach,
> streaming logs, port-forwarding, metrics, pulse/xray/RBAC/helm/
> workloads/containers/sanitizers/scans views, skins, plugins, hotkeys,
> custom views/jumps, node shell, benchmarks — remaining gaps tracked
> honestly in [PARITY.md](PARITY.md). Parity target is k9s master.

## Try it

No cluster handy? Demo mode runs against built-in data:

```sh
cargo run --release -- --demo -A
```

Against a real cluster (uses your kubeconfig, same as kubectl/k9s):

```sh
cargo run --release -- -A                  # all namespaces
cargo run --release -- -n kube-system -c po
cargo run --release -- --context my-ctx --readonly
```

## Keys

k9s-compatible subset: `:` command (`:po`, `:deploy`, `:svc`, `:ns`,
`:ctx`, `:workloads`, `:pf`, `:quit`, full GVRs like
`:apps/v1/deployments`, CRDs by name),
`/` filter (substring, `label=value`, `!inverse`, `re:regex`, `fz:fuzzy`),
`?` help, `j/k` move, `enter` drill in (pod → containers,
workload → pods), `d` describe + events, `y` YAML (`x` decodes secrets),
`e` edit in `$EDITOR`, `l` streaming pod logs, `s` shell/scale,
`a` attach, `f` port-forward, `ctrl-r` restart rollout,
`c` cordon/uncordon, `D` drain, `K` kill, `t` trigger/rerun,
`Y` copy name, `ctrl-d` delete, `space` mark + bulk delete,
`L` label, `A` annotate, `i` set image, `B` rollback, `n` namespace
picker, `b` benchmark service, mouse scroll/click, `0` all namespaces, `1-9` favorite
namespaces, `[`/`]` back/forward, `r` refresh, `ctrl-c` quit.

## Benchmarks

Against k9s v0.60.0, both pointed at a mock apiserver serving 10,000
pods (median of 5 runs, small 1.5-CPU VM; reproduce with
`python3 scripts/benchmark.py --k9s /path/to/k9s`):

| Metric | k9s | kube-oxide |
|---|---|---|
| Binary size | 139.4 MB | **8.8 MB** (16× smaller) |
| `version` startup | ~78 ms | **~2.7 ms** (~29× faster) |
| TUI first pods render (10k pods) | ~1.9–2.9 s | **~0.62 s** (~3–4.5× faster) |
| RSS after settle (10k pods) | ~183 MB | **~120 MB** (~35% less) |

Caveats: the mock apiserver is not a real cluster, and k9s does more
work at startup (discovery, RBAC checks, metrics, CRD informers) that
kube-oxide doesn't yet — so the render gap will narrow as parity grows.
The size/startup/memory gaps are structural.

## Configuration

Existing k9s config carries over: kube-oxide reads
`$XDG_CONFIG_HOME/k9s/config.yaml` and `$XDG_DATA_HOME/k9s/aliases.yaml`
(its own `kube-oxide/` dirs take precedence if present). CLI flags mirror
k9s (`--readonly`, `--all-namespaces`, `--command`, `--refresh`,
`--kubeconfig`, `--context`, `--namespace`, ...). Run with `--help`.

## Development

```sh
cargo test            # unit + mock-apiserver integration tests
cargo clippy --all-targets
cargo fmt
```

No cluster, Docker, or kind is needed for the test suite: integration
tests run against a mock Kubernetes API server. See
[AGENTS.md](AGENTS.md) for contribution rules and
[PARITY.md](PARITY.md) for the porting checklist.

## License

Apache-2.0, same as k9s. kube-oxide is a port of k9s by Fernand Galiana
and contributors; all credit for the original design goes to them.
