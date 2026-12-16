// SPDX-License-Identifier: Apache-2.0
//! kube-oxide: a Rust port of k9s (https://github.com/derailed/k9s).
//!
//! Parity is tracked in PARITY.md. The upstream reference point for this
//! port is k9s master @ abdf5a7 (2026-12-12); re-sync that file whenever
//! upstream moves.

pub mod agent;
pub mod app;
pub mod cli;
pub mod client;
pub mod config;
pub mod demo;
pub mod helm;
pub mod kubectl;
pub mod resource;
pub mod ui;
