// SPDX-License-Identifier: Apache-2.0
//! krew-oxide entry point. Implementation lives in kubectl/krew_cmd.rs
//! (shared flag parsing/helpers); this module is the stable public
//! surface so the krew binaries do not route through kubectl::run.

pub async fn run(args: Vec<String>) -> i32 {
    crate::kubectl::run_krew(args).await
}
