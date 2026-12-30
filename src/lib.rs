// SPDX-License-Identifier: Apache-2.0
//! The Kubernetes tools you use every day, rewritten in Rust:
//! [k9s](https://github.com/derailed/k9s),
//! [kubectl](https://kubernetes.io/docs/reference/kubectl/),
//! [Helm](https://github.com/helm/helm), and
//! [Krew](https://github.com/kubernetes-sigs/krew), plus a handful
//! of smaller tools, in one small crate. Same keybindings, same
//! config files, one much smaller, faster binary.
//!
//! This crate is primarily a command-line program, not a library:
//! almost everything is crate-internal, and the one public module,
//! [`multicall`], is the binary entry point that routes an
//! invocation to the right tool. If you are here from crates.io,
//! you almost certainly want to install the binary (below) rather
//! than depend on the crate.
//!
//! # Install
//!
//! Homebrew (installs the tool-name symlinks for you):
//!
//! ```sh
//! brew tap sahilmgandhi/tap
//! brew install kube-oxide
//! ```
//!
//! Cargo (Rust 1.101 or newer) installs one multicall binary;
//! add the tool-name symlinks yourself:
//!
//! ```sh
//! cargo install kube-oxide
//! for n in k9s-oxide k9s-o kubectl-oxide ko-ctl helm-oxide h-o krew-oxide k-o; do
//!   ln -sf ~/.cargo/bin/kube-oxide ~/.cargo/bin/$n
//! done
//! ```
//!
//! (Without the symlinks, the same binary also accepts the
//! selector form `kube-oxide k9s|kubectl|helm|krew ...`.)
//! Release tarballs include the symlinks. Or build from source
//! with `cargo build --release`.
//!
//! | Tool (symlink name) | Short | What it is |
//! |---|---|---|
//! | `k9s-oxide` | `k9s-o` | k9s terminal UI port |
//! | `kubectl-oxide` | `ko-ctl` | kubectl port, plus extra tools below |
//! | `helm-oxide` | `h-o` | Helm port: template, install, upgrade, repos |
//! | `krew-oxide` | `k-o` | Krew plugin manager port |
//!
//! Extra tools ride along as `kubectl-oxide` subcommands: stern,
//! tree, capacity, ctx/ns, popeye, conform, kubecm, and `--color`
//! output. There is also a JSON CLI and MCP server for scripting
//! and AI agents. Downloads (Helm charts/repos/OCI, Krew plugins)
//! are in-process HTTPS — no `curl`/`helm`/`tar` subprocess; Krew
//! index sync uses the system `git`.
//!
//! # Try it
//!
//! No cluster handy? Demo mode runs against built-in fake data:
//!
//! ```sh
//! k9s-o --demo -A
//! ```
//!
//! Against a real cluster everything uses your kubeconfig, same
//! as kubectl:
//!
//! ```sh
//! k9s-o -A                                  # all namespaces
//! kubectl-oxide get pods -A
//! helm-oxide template my-release ./chart
//! krew-oxide search ctx
//! ```
//!
//! `k9s-oxide --readonly` is worth knowing about. It turns off
//! everything that changes the cluster: delete, scale, edit,
//! shell, plugins, all of it. Good for poking around production.
//!
//! # Cargo features
//!
//! Exactly one TLS crypto provider must be selected; the two are
//! mutually exclusive and enabling both (or neither) is a compile
//! error with the fix in the message.
//!
//! - `ring` (default) — the usual build.
//! - `fips` — FIPS 140-3 validated crypto via aws-lc-rs. Build it
//!   with `cargo build --no-default-features --features fips`.
//!   On macOS the FIPS module is a shared library that must ship
//!   next to the binary; see
//!   [SECURITY.md](https://github.com/sahilmgandhi/kube-oxide/blob/master/SECURITY.md)
//!   for the details and the `cargo install` caveat.
//!
//! # Maturity
//!
//! These tools are young. Start read-only (`k9s-oxide
//! --readonly`, read-only `kubectl-oxide`, `helm-oxide
//! template`/`lint`), verify mutating commands against a
//! non-production cluster, and diff `helm-oxide template` output
//! against upstream Helm for your charts before trusting a
//! release to it. Known gaps are listed in the
//! [README](https://github.com/sahilmgandhi/kube-oxide#readme).
//! The k9s reference point is k9s master @ abdf5a7 (2026-12-12);
//! re-sync whenever upstream moves.
//!
//! # More documentation
//!
//! - [k9s-oxide](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/k9s-oxide.md)
//!   — the k9s TUI port: keys, benchmarks, multiplexers,
//!   configuration
//! - [kubectl-oxide](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/kubectl-oxide.md)
//!   — the kubectl port
//! - [helm-oxide](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/helm-oxide.md)
//!   — the Helm port
//! - [krew-oxide](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/krew-oxide.md)
//!   — the Krew port
//! - [Extra tools](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/tools.md)
//!   — stern, tree, capacity, ctx/ns, popeye, conform, kubecm
//! - [Scripting and AI agents](https://github.com/sahilmgandhi/kube-oxide/blob/master/docs/agents.md)
//!   — JSON CLI and MCP server
//! - [CHANGELOG.md](https://github.com/sahilmgandhi/kube-oxide/blob/master/CHANGELOG.md)
//!   — changes per release
//! - [Project site](https://www.sahilmgandhi.com/kube-oxide/)

// Exactly one TLS crypto provider (#55). With both `ring` and
// `fips` enabled (e.g. `cargo build --features fips` without
// `--no-default-features`, or `--all-features`), rustls cannot
// pick a process-default provider and panics at the first TLS
// connection; with neither, the same panic happens. Fail at
// compile time with the fix instead.
#[cfg(all(feature = "ring", feature = "fips"))]
compile_error!(
    "features `ring` and `fips` are mutually exclusive: for a FIPS build use \
     `cargo build --no-default-features --features fips`"
);
#[cfg(not(any(feature = "ring", feature = "fips")))]
compile_error!(
    "no TLS crypto provider selected: enable the default `ring` feature, or \
     build FIPS with `cargo build --no-default-features --features fips`"
);

pub(crate) mod agent;
pub(crate) mod app;
pub(crate) mod cli;
pub(crate) mod cli_shared;
pub(crate) mod client;
pub(crate) mod config;
pub(crate) mod crypto;
pub(crate) mod demo;
pub(crate) mod describe;
pub(crate) mod fsutil;
pub(crate) mod helm;
pub(crate) mod http_client;
pub(crate) mod krew;
pub(crate) mod kubectl;
pub(crate) mod manpages;
// The sole public module (#90): the binary entry point. Every
// other module is crate-internal; the mock-apiserver tests
// that used to need `client`/`resource` public now live
// in-crate under `#[cfg(test)]` below.
pub mod fuzzing;
pub mod multicall;
pub(crate) mod resource;
pub(crate) mod tui;
pub(crate) mod types;
pub(crate) mod ui;
pub(crate) mod util;
pub(crate) mod yaml;

#[cfg(test)]
mod coverage2_tests;
#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod issue31_mock_tests;
#[cfg(test)]
mod mock_apiserver_tests;
