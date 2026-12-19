// SPDX-License-Identifier: Apache-2.0
//! Multicall dispatch (#86): one implementation, routed by argv[0].
//!
//! Every shipped binary is the same multicall binary; the name it
//! is invoked as (symlink or copy) selects the tool:
//! `k9s-oxide`/`k9so`, `kubectl-oxide`/`ko-ctl`,
//! `helm-oxide`/`h-o`, `krew-oxide`/`k-o`. Invoked as
//! `kube-oxide`, the first argument names the tool instead
//! (`kube-oxide helm list`, `kube-oxide k9so --demo`).
//! Release tarballs/Homebrew/Docker install the long names plus
//! short-name symlinks, so only four binaries are linked.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    K9s,
    Kubectl,
    Helm,
    Krew,
}

pub fn tool_for_name(name: &str) -> Option<Tool> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let base = base.strip_suffix(".exe").unwrap_or(base);
    match base {
        "k9s-oxide" | "k9so" => Some(Tool::K9s),
        "kubectl-oxide" | "ko-ctl" => Some(Tool::Kubectl),
        "helm-oxide" | "h-o" => Some(Tool::Helm),
        "krew-oxide" | "k-o" => Some(Tool::Krew),
        _ => None,
    }
}

/// Resolve (tool, args) from argv[0] + args. `fallback` is the
/// tool the binary was built as, used for unrecognized names
/// (e.g. a renamed copy) so existing behavior is preserved.
pub fn resolve(argv0: &str, args: Vec<String>, fallback: Tool) -> (Tool, Vec<String>) {
    if let Some(tool) = tool_for_name(argv0) {
        return (tool, args);
    }
    let base = argv0.rsplit(['/', '\\']).next().unwrap_or(argv0);
    if (base == "kube-oxide" || base == "kube-oxide.exe")
        && let Some((first, rest)) = args.split_first() {
            if let Some(tool) = tool_for_name(first) {
                return (tool, rest.to_vec());
            }
            // `kube-oxide helm|kubectl|krew|k9s ...`
            let tool = match first.as_str() {
                "k9s" => Some(Tool::K9s),
                "kubectl" => Some(Tool::Kubectl),
                "helm" => Some(Tool::Helm),
                "krew" => Some(Tool::Krew),
                _ => None,
            };
            if let Some(tool) = tool {
                return (tool, rest.to_vec());
            }
        }
    (fallback, args)
}

/// Run the resolved tool. K9s parses std::env::args itself, so it
/// only works when invoked under its own name (or as fallback);
/// `kube-oxide k9s ...` extra args are not forwarded (documented).
pub async fn run(fallback: Tool) -> i32 {
    let mut argv = std::env::args();
    let argv0 = argv.next().unwrap_or_default();
    let args: Vec<String> = argv.collect();
    let (tool, args) = resolve(&argv0, args, fallback);
    match tool {
        Tool::K9s => match crate::tui::run().await {
            Ok(()) => 0,
            Err(e) => {
                if let Some(code) = crate::exit_code_of(&e) {
                    return code;
                }
                eprintln!("Error: {e:#}");
                1
            }
        },
        Tool::Kubectl => crate::kubectl::run(args).await,
        Tool::Helm => crate::helm::run(args).await,
        Tool::Krew => crate::krew::run(args).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_by_argv0() {
        assert_eq!(tool_for_name("/usr/bin/k9so"), Some(Tool::K9s));
        assert_eq!(tool_for_name("ko-ctl.exe"), Some(Tool::Kubectl));
        assert_eq!(tool_for_name("h-o"), Some(Tool::Helm));
        assert_eq!(tool_for_name("k-o"), Some(Tool::Krew));
        let (t, a) = resolve("kube-oxide", vec!["helm".into(), "list".into()], Tool::K9s);
        assert_eq!(t, Tool::Helm);
        assert_eq!(a, vec!["list".to_string()]);
        let (t, _) = resolve("renamed", vec![], Tool::Krew);
        assert_eq!(t, Tool::Krew);
    }
}
