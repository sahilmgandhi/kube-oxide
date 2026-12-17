# kube-oxide

[![crates.io](https://img.shields.io/crates/v/kube-oxide.svg)](https://crates.io/crates/kube-oxide)
[![crates.io downloads](https://img.shields.io/crates/d/kube-oxide.svg)](https://crates.io/crates/kube-oxide)
[![license](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

A Rust port of [k9s](https://github.com/derailed/k9s), the terminal UI
for Kubernetes. Same keybindings, same config files, much smaller and
faster binary. If you use k9s or kubectl all day and want a lighter
Kubernetes TUI, this is that.

This started as an experiment: how much of k9s can one generic engine
cover, and what does that buy you? The answer so far is most of it.
[PARITY.md](PARITY.md) tracks what's done, what's partial, and what
isn't there yet, feature by feature. If something in k9s matters to
you and isn't working here, that file will say so.

![Pods view](docs/images/pods.svg)

Binaries: `k9s-oxide` (`k9so`), `kubectl-oxide` (`ko-ctl`),
`helm-oxide` (`h-o`), and `krew-oxide` (`k-o`).

## Install

```sh
cargo install kube-oxide
```

That gives you `k9s-oxide`/`k9so`, `kubectl-oxide`/`ko-ctl`,
`helm-oxide`/`h-o`, and `krew-oxide`/`k-o`. Or build from
source with `cargo build --release`.

## Try it

No cluster handy? Demo mode runs against built-in fake data:

```sh
k9s-oxide --demo -A
```

Against a real cluster it uses your kubeconfig, same as kubectl:

```sh
k9s-oxide -A                              # all namespaces
k9s-oxide -n kube-system -c po
k9s-oxide --context my-ctx --readonly
```

`--readonly` is worth knowing about. It turns off everything that
changes the cluster: delete, scale, edit, shell, plugins, all of it.
Good for poking around production.

## What's in here

- [kube-oxide](docs/kube-oxide.md) — the k9s TUI port: keys,
  benchmarks, multiplexers, configuration
- [kubectl-oxide](docs/kubectl-oxide.md) — the kubectl port
- [Extra tools](docs/tools.md) — stern, tree, capacity, ctx/ns,
  popeye, conform, kubecm, helm, krew
- [Scripting and AI agents](docs/agents.md) — JSON CLI and MCP server
- [PARITY.md](PARITY.md) / [KUBECTL_PARITY.md](KUBECTL_PARITY.md) —
  honest checklists of what's done and what isn't

## Development

```sh
cargo test
cargo clippy --all-targets
cargo fmt
```

The test suite needs no cluster. Integration tests run against a
mock apiserver. For a closer-to-real setup there are two scripts:

- `scripts/envtest.sh` runs a real etcd + kube-apiserver +
  controller-manager from downloaded binaries
- `scripts/kwok-test.sh` adds a scheduler and KWOK (a fake kubelet),
  which is enough to exercise logs, exec, and port-forwarding
  through a real apiserver without Docker

`scripts/kind-test.sh` does the same against kind if you have
Docker. See [AGENTS.md](AGENTS.md) for how work is organized here
and [PARITY.md](PARITY.md) for the checklist.

## License

Apache-2.0, same as k9s. kube-oxide is a port; the design is
Fernand Galiana's and the k9s contributors', and the credit for it
is theirs.
