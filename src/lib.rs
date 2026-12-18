// SPDX-License-Identifier: Apache-2.0
//! kube-oxide: Rust ports of k9s, kubectl, Helm, and Krew, plus
//! smaller tools (stern, tree, capacity, ctx/ns, popeye, conform,
//! kubecm) and a JSON CLI / MCP agent surface.
//!
//! Parity is tracked in PARITY.md (k9s) and KUBECTL_PARITY.md
//! (kubectl/Helm/Krew/tools). The k9s reference point is k9s master
//! @ abdf5a7 (2026-12-12); re-sync whenever upstream moves.

pub mod agent;
pub mod app;
pub mod cli;
pub mod client;
pub mod config;
pub mod demo;
pub mod helm;
pub mod krew;
pub mod kubectl;
pub mod resource;
pub mod tui;
pub mod ui;
