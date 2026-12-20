// SPDX-License-Identifier: Apache-2.0
//! kube-oxide: Rust ports of k9s, kubectl, Helm, and Krew, plus
//! smaller tools (stern, tree, capacity, ctx/ns, popeye, conform,
//! kubecm) and a JSON CLI / MCP agent surface.
//!
//! Remaining known gaps are listed in the README. The k9s
//! reference point is k9s master @ abdf5a7 (2026-12-12); re-sync
//! whenever upstream moves.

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
// The sole public module (#90): the binary entry point. Every
// other module is crate-internal; the mock-apiserver tests
// that used to need `client`/`resource` public now live
// in-crate under `#[cfg(test)]` below.
pub mod multicall;
pub(crate) mod resource;
pub(crate) mod tui;
pub(crate) mod types;
pub(crate) mod ui;
pub(crate) mod util;
pub(crate) mod yaml;

#[cfg(test)]
mod issue31_mock_tests;
#[cfg(test)]
mod mock_apiserver_tests;
