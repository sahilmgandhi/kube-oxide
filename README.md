# kube-oxide

[![crates.io](https://img.shields.io/crates/v/kube-oxide.svg)](https://crates.io/crates/kube-oxide)
[![crates.io downloads](https://img.shields.io/crates/d/kube-oxide.svg)](https://crates.io/crates/kube-oxide)
[![license](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)

The Kubernetes tools you use every day, rewritten in Rust:
[k9s](https://github.com/derailed/k9s), kubectl, Helm, and Krew,
plus a handful of smaller tools, in one small crate. Same
keybindings, same config files, much smaller and faster binaries.

| Binary | Short | What it is |
|---|---|---|
| `k9s-oxide` | `k9so` | k9s terminal UI port |
| `kubectl-oxide` | `ko-ctl` | kubectl port, plus extra tools below |
| `helm-oxide` | `h-o` | Helm port: template, install, upgrade, repos |
| `krew-oxide` | `k-o` | Krew plugin manager port |

Extra tools ride along as `kubectl-oxide` subcommands: stern, tree,
capacity, ctx/ns, popeye, conform, kubecm, and `--color` output.
There's also a JSON CLI and MCP server for scripting and AI agents.

This started as an experiment: how much of k9s can one generic engine
cover, and what does that buy you? It kept growing. [PARITY.md](PARITY.md)
and [KUBECTL_PARITY.md](KUBECTL_PARITY.md) track what's done, what's
partial, and what isn't there yet, feature by feature. If something
matters to you and isn't working here, those files will say so.

![Pods view](docs/images/pods.svg)

## Install

```sh
cargo install kube-oxide
```

That gives you all eight binaries above. Or build from source with
`cargo build --release`.

## Try it

No cluster handy? Demo mode runs against built-in fake data:

```sh
k9s-oxide --demo -A
```

Against a real cluster everything uses your kubeconfig, same as
kubectl:

```sh
k9s-oxide -A                              # all namespaces
kubectl-oxide get pods -A
helm-oxide template my-release ./chart
krew-oxide search ctx
```

`k9s-oxide --readonly` is worth knowing about. It turns off
everything that changes the cluster: delete, scale, edit, shell,
plugins, all of it. Good for poking around production.

## What's in here

- [k9s-oxide](docs/k9s-oxide.md) — the k9s TUI port: keys,
  benchmarks, multiplexers, configuration
- [kubectl-oxide](docs/kubectl-oxide.md) — the kubectl port
- [helm-oxide](docs/helm-oxide.md) — the Helm port
- [krew-oxide](docs/krew-oxide.md) — the Krew port
- [Extra tools](docs/tools.md) — stern, tree, capacity, ctx/ns,
  popeye, conform, kubecm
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
and the parity files for the checklists.

## License

Apache-2.0. kube-oxide is a port of k9s, kubectl, Helm, and Krew;
the designs are their authors' and contributors', and the credit
for them is theirs.
