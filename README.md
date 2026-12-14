# kube-oxide

A kubectl alternative written in Rust — a port of
[k9s](https://github.com/derailed/k9s) for blazing-fast cluster management
in your terminal.

> Status: early. The core is in place (generic resource engine, TUI,
> command/filter/help, YAML/describe/edit, logs, scale, delete, contexts,
> CRDs via discovery), and everything not yet ported is tracked honestly
> in [PARITY.md](PARITY.md). Parity target is k9s master.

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
`:ctx`, `:quit`, full GVRs like `:apps/v1/deployments`, CRDs by name),
`/` filter (substring or `label=value`), `?` help, `j/k` move,
`enter` drill in, `d` describe, `y` YAML, `e` edit in `$EDITOR`,
`l` streaming pod logs, `s` shell/scale, `a` attach, `f` port-forward,
`ctrl-d` delete,
`0` all namespaces,
`r` refresh, `ctrl-c` quit.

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
