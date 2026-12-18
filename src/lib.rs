// SPDX-License-Identifier: Apache-2.0
//! kube-oxide: Rust ports of k9s, kubectl, Helm, and Krew, plus
//! smaller tools (stern, tree, capacity, ctx/ns, popeye, conform,
//! kubecm) and a JSON CLI / MCP agent surface.
//!
//! Parity is tracked in PARITY.md (k9s) and KUBECTL_PARITY.md
//! (kubectl/Helm/Krew/tools). The k9s reference point is k9s master
//! @ abdf5a7 (2026-12-12); re-sync whenever upstream moves.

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

pub mod agent;
pub mod app;
pub mod cli;
pub mod client;
pub mod config;
pub mod crypto;
pub mod demo;
pub(crate) mod fsutil;
pub mod helm;
pub mod krew;
pub mod kubectl;
pub mod resource;
pub mod tui;
pub mod ui;
pub mod yaml;
