// SPDX-License-Identifier: Apache-2.0
//! krew-oxide entry point (#33): independent of
//! `kubectl::run`. Command implementations live in
//! [`cli`]; shared pre-dispatch (help/version/leading
//! globals/flag parsing) lives in `crate::cli_shared`.

pub(crate) mod cli;

/// krew-oxide CLI entry point.
pub async fn run(args: Vec<String>) -> i32 {
    let prepared = match crate::cli_shared::prepare(crate::cli_shared::CliTool::Krew, args) {
        Ok(prepared) => prepared,
        Err(code) => return code,
    };
    run_prepared(&prepared.opts).await
}

/// Dispatch an already-prepared krew invocation. The
/// `kubectl-oxide krew ...` subcommand delegates here with
/// opts from the shared prepare, so normalization and its
/// error messages happen exactly once.
pub(crate) async fn run_prepared(opts: &crate::kubectl::GlobalOpts) -> i32 {
    crate::cli_shared::finish(cli::cmd_krew(opts).await)
}

#[cfg(test)]
mod tests {
    #[test]
    fn krew_entry_exists() {
        // run() is exercised via cli tests; assert signature compiles.
        let _ = super::run;
    }
}
