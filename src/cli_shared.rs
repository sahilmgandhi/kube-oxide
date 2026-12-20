// SPDX-License-Identifier: Apache-2.0
//! Shared CLI entry plumbing for kubectl/helm/krew (#85): the
//! helm/krew entry points live in `crate::helm`/`crate::krew`
//! and only share argument prefixing + runtime setup with
//! kubectl. Remaining coupling: helm/krew command dispatch and
//! flag parsing still live under `crate::kubectl`
//! (`helm_cmd`/`krew_cmd`/`opts`), because they share
//! `GlobalOpts` and helpers with kubectl commands; extracting
//! those is a larger move than this slice.

/// Args for the shared dispatcher: tool name first, as if the
/// user ran `kubectl-oxide helm ...` / `kubectl-oxide krew ...`.
pub(crate) fn prefixed_args(tool: &str, args: Vec<String>) -> Vec<String> {
    let mut full = vec![tool.to_string()];
    full.extend(args);
    full
}

/// Process setup every CLI tool needs before any TLS or output:
/// crypto provider (FIPS assert in fips builds) and SIGPIPE
/// default so `| head` dies quietly like kubectl.
pub(crate) fn install_runtime() -> Result<(), String> {
    crate::crypto::install_crypto_provider().map_err(|e| e.to_string())?;
    #[cfg(unix)]
    unsafe {
        // SIGPIPE=13, SIG_DFL=0 on Linux/macOS; no libc dep.
        unsafe extern "C" {
            fn signal(signum: i32, handler: usize) -> usize;
        }
        signal(13, 0);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixed_args_puts_tool_first() {
        assert_eq!(
            prefixed_args("helm", vec!["list".into(), "-A".into()]),
            vec!["helm", "list", "-A"]
        );
        assert_eq!(prefixed_args("krew", vec![]), vec!["krew"]);
    }
}
