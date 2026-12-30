# kube-oxide

[![CI](https://github.com/sahilmgandhi/kube-oxide/actions/workflows/ci.yml/badge.svg)](https://github.com/sahilmgandhi/kube-oxide/actions/workflows/ci.yml)
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/sahilmgandhi/kube-oxide/badge)](https://scorecard.dev/viewer/?uri=github.com/sahilmgandhi/kube-oxide)
[![crates.io](https://img.shields.io/crates/v/kube-oxide.svg)](https://crates.io/crates/kube-oxide)
[![crates.io downloads](https://img.shields.io/crates/d/kube-oxide.svg)](https://crates.io/crates/kube-oxide)
[![docs.rs](https://docs.rs/kube-oxide/badge.svg)](https://docs.rs/kube-oxide)
[![license](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](https://github.com/sahilmgandhi/kube-oxide/blob/master/LICENSE)
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/19045/badge)](https://www.bestpractices.dev/projects/19045)
[![M8ven Score](https://m8ven.ai/badge/mcp/sahilmgandhi-kube-oxide-amdy2m?v=a37f109c37bf4382eb271b4e49190f81)](https://m8ven.ai/mcp/sahilmgandhi-kube-oxide-amdy2m?s=readme)

The Kubernetes tools you use every day, rewritten in Rust:
[k9s](https://github.com/derailed/k9s),
[kubectl](https://kubernetes.io/docs/reference/kubectl/),
[Helm](https://github.com/helm/helm), and
[Krew](https://github.com/kubernetes-sigs/krew),
plus a handful of smaller tools, in one small crate. Same
keybindings, same config files, one much smaller, faster binary.

| Tool (symlink name) | Short | What it is |
|---|---|---|
| `k9s-oxide` | `k9s-o` | k9s terminal UI port |
| `kubectl-oxide` | `ko-ctl` | kubectl port, plus extra tools below |
| `helm-oxide` | `h-o` | Helm port: template, install, upgrade, repos |
| `krew-oxide` | `k-o` | Krew plugin manager port |

Extra tools ride along as `kubectl-oxide` subcommands: stern, tree,
capacity, ctx/ns, popeye, conform, kubecm, and `--color` output.
There's also a JSON CLI and an MCP server (43 tools: kubectl, Helm,
and Krew reads, plus write-gated mutations) for scripting and AI agents.
All 43 MCP tools run in-process — no cold subprocess per call.
Downloads (Helm charts/repos/OCI, Krew plugins) are in-process
HTTPS — no `curl`/`helm`/`tar` subprocess; Krew index sync uses
the system `git`.

## Benchmarks

Measured 2026-12-29 (#171, `master` at `b7a117d7`, `1.6.0`) on an
Apple M4 Max, macOS arm64, against k9s v0.60.0, kubectl v1.36.1,
Helm v4.3.3, and Krew v0.5.0 on the same machine:

| Metric | Upstream | kube-oxide |
|---|---:|---:|
| Binary size (all four tools) | 254.90 MiB combined | **17.46 MiB** |
| k9s startup / TUI render, 1k pods | 40.92 ms / 737 ms | **5.76 ms / 12 ms** |
| k9s TUI render, 10k pods | 786 ms / 178 MB | **42 ms / 121 MB** |
| kubectl startup / `get po -A`, 10k pods | 20.25 ms / 396.42 ms | **3.93 ms / 54.46 ms** |
| Helm startup / k3s `list -A` | 22.77 ms / 26.96 ms | **6.20 ms / 10.58 ms** |
| Krew `search ctx` (444 plugins) | 65.03 ms | **13.44 ms** |
| MCP warm `list(pods)` / `helm_list` | — | **1.39 ms / 1.42 ms** |

Full tables, methodology, and honest tradeoffs (giant umbrella-chart
templating and `.tgz` disk unpack) are in the per-tool docs linked
below.

This started as an experiment: how much of k9s can one generic engine
cover, and what does that buy you? It kept growing.

Known gaps: `HELM_DRIVER=sql` (Postgres release storage) works
in the default build but not the FIPS build (Postgres SCRAM/MD5
auth is not FIPS-validated); `secret` (default), `configmap`,
and `memory` work in both;
template integers do not distinguish Go `int` literals from
`int64` values (`typeOf 1` reports `int64`, Helm reports `int`);
`helm verify` needs a `gpg` binary for the signature check;
real-cluster-only verification (multi-node drain, TUI mutations, mTLS
intermediates, macOS/ARM release builds); FIPS build is build/test
verified on Linux with no FIPS artifacts published (macOS FIPS
needs the AWS-LC dylib shipped next to the binary, see SECURITY.md);
macOS release binaries are unsigned and unnotarized. Internally,
helm/krew have their own entry points and dispatch
(`src/helm/cli`, `src/krew/cli`); shared flag parsing
(GlobalOpts) still lives under the kubectl module.

![Pods view](https://raw.githubusercontent.com/sahilmgandhi/kube-oxide/master/docs/images/pods.svg)

<details>
<summary>More screenshots: pulse, describe, logs</summary>

![Pulse view](https://raw.githubusercontent.com/sahilmgandhi/kube-oxide/master/docs/images/pulse.svg)
![Describe view](https://raw.githubusercontent.com/sahilmgandhi/kube-oxide/master/docs/images/describe.svg)
![Logs view](https://raw.githubusercontent.com/sahilmgandhi/kube-oxide/master/docs/images/logs.svg)

</details>

## Install

Homebrew (macOS/Linux, installs the tool-name symlinks for you;
Homebrew's `rust` formula is at 1.101.0, meeting the MSRV below):

```sh
brew tap sahilmgandhi/tap
brew install kube-oxide
```

Cargo (Rust 1.101 or newer):

```sh
cargo install kube-oxide
# cargo installs one multicall binary; add the tool-name symlinks:
for n in k9s-oxide k9s-o kubectl-oxide ko-ctl helm-oxide h-o krew-oxide k-o; do
  ln -sf ~/.cargo/bin/kube-oxide ~/.cargo/bin/$n
done
```

(Without the symlinks, the same binary also accepts the selector
form `kube-oxide k9s|kubectl|helm|krew ...`.)

Prebuilt tarballs are on the
[GitHub releases page](https://github.com/sahilmgandhi/kube-oxide/releases)
(they include the symlinks). Or build from source with
`cargo build --release`. The Dockerfiles build with the official
`rust:1.101.0` images (slim for `Dockerfile`, full for
`Dockerfile.fips`), matching the MSRV.

Man pages (`man/`) and shell completions (`completions/`, bash/zsh/fish)
for all four tools are in the repo and installed by Homebrew. From a
source checkout, regenerate them with `kube-oxide generate-man man`
and `kube-oxide generate-completions completions`. Each tool also
prints its own completions: `k9s-oxide completion bash`,
`kubectl-oxide completion bash`, `helm-oxide completion bash`.

## Try it

No cluster handy? Demo mode runs against built-in fake data:

```sh
k9s-o --demo -A
```

Against a real cluster everything uses your kubeconfig, same as
kubectl:

```sh
k9s-o -A                                  # all namespaces
kubectl-oxide get pods -A
helm-oxide template my-release ./chart
krew-oxide search ctx
```

`k9s-oxide --readonly` is worth knowing about. It turns off
everything that changes the cluster: delete, scale, edit, shell,
plugins, all of it. Good for poking around production.

## Maturity and safe adoption

These tools are young and known gaps are listed above (and as
GitHub issues), but different operations carry very different
blast radii.
Adopt in stages:

- **Start here (read-only):** `k9s-oxide --readonly`, read-only
  `kubectl-oxide` (`get`, `describe`, `logs`, `top`, `events`,
  `explain`), `helm-oxide template`/`lint`, and local `krew-oxide`.
- **Verify before production:** mutating `kubectl-oxide` commands
  (`apply`, `kustomize`, `patch`, `delete`, `drain`, `cp`, `exec`,
  `ctx`, `kubecm`) and the MCP server — run `k9s-oxide mcp`
  read-only (no `--write`) unless you mean it. Try these against a
  non-production cluster first and diff against upstream kubectl.
- **Experimental:** `helm-oxide` release mutations (`install`,
  `upgrade`, `rollback`, `uninstall`). The template engine is a
  Go-template/Sprig subset; diff `helm-oxide template` output
  against upstream Helm for your charts before trusting a release
  to it.

## What's in here

- [k9s-oxide](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/k9s-oxide.md) — the k9s TUI port: keys,
  benchmarks, multiplexers, configuration
- [kubectl-oxide](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/kubectl-oxide.md) — the kubectl port
- [helm-oxide](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/helm-oxide.md) — the Helm port
- [krew-oxide](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/krew-oxide.md) — the Krew port
- [Extra tools](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/tools.md) — stern, tree, capacity, ctx/ns,
  popeye, conform, kubecm
- [Scripting and AI agents](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/agents.md) — JSON CLI and MCP server
- [Architecture](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/architecture.md),
  [quality metrics](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/quality.md), and
  [OpenSSF status](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/openssf.md)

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
Docker. See [AGENTS.md](https://github.com/sahilmgandhi/kube-oxide/blob/master/AGENTS.md) for how work is organized here.

For a real (disposable) cluster, two more scripts (#103); run
them through the interpreter explicitly, since snapshot pushes
strip executable bits:

```sh
# Read-only benchmark + parity vs upstream kubectl/helm.
# --context is required; prod-looking names are refused
# without --allow-prod-like. Report is sanitized (no names).
python3 scripts/cluster-bench.py --context kind-test --runs 5

# Mutating end-to-end checks (drain/PDB, cp, exec,
# port-forward, server-side apply, rollout, Helm lifecycle
# and cross-compat). Disposable contexts only
# (kind-*/k3d-*/staging/test) unless you pass
# --i-understand-disposable.
bash scripts/cluster-e2e.sh --context kind-test --watch-seconds 30
```

Release integrity (checksums, cosign/attestation verification,
unsigned macOS binaries, FIPS builds) is documented in
[SECURITY.md](https://github.com/sahilmgandhi/kube-oxide/blob/master/SECURITY.md).
Changes per release are in
[CHANGELOG.md](https://github.com/sahilmgandhi/kube-oxide/blob/master/CHANGELOG.md).

## License

Apache-2.0. kube-oxide is a port of k9s, kubectl, Helm, and Krew;
the designs are their authors' and contributors', and the credit
for them is theirs.
