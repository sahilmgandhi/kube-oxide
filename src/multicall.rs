// SPDX-License-Identifier: Apache-2.0
//! Multicall dispatch (#86): one binary, routed by `argv[0]`.
//!
//! The only shipped binary is `kube-oxide`. Invoked under a tool
//! name (symlink or copy) it runs that tool: `k9s-oxide`/`k9s-o`,
//! `kubectl-oxide`/`ko-ctl`, `helm-oxide`/`h-o`,
//! `krew-oxide`/`k-o`. Invoked as `kube-oxide`, the first argument
//! names the tool instead (`kube-oxide helm list`,
//! `kube-oxide k9s --demo`); with no tool selector, arguments are
//! forwarded to k9s-oxide (`kube-oxide --demo -A`,
//! `kube-oxide version`), and bare `kube-oxide`/`--help` prints
//! usage. Release tarballs/Homebrew/Docker install `kube-oxide`
//! plus the eight tool-name symlinks; `cargo install kube-oxide`
//! installs only `kube-oxide` (use the selector form, or symlink
//! the tool names yourself).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    /// k9s-oxide, the k9s terminal UI port.
    K9s,
    /// kubectl-oxide, the kubectl port (plus extra tools).
    Kubectl,
    /// helm-oxide, the Helm port.
    Helm,
    /// krew-oxide, the Krew plugin manager port.
    Krew,
}

/// What an invocation resolves to. The `&'static str` is the
/// canonical invoked name (`k9s-o` stays `k9s-o`), used as the
/// synthetic `argv[0]` when forwarding args to a tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Dispatch {
    /// Run this tool under the given invoked name with these args.
    Tool(Tool, &'static str, Vec<String>),
    /// Print usage (bare `kube-oxide`, `--help`).
    Usage,
    /// Print the kube-oxide version (`--version`).
    Version,
}

fn base_name(name: &str) -> &str {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.trim_suffix(".exe")
}

/// Tool-name lookup: the eight symlink names, plus the legacy
/// `k9so` alias (renamed to `k9s-o`; old symlinks keep working
/// and canonicalize to the new name).
fn lookup(name: &str) -> Option<(Tool, &'static str)> {
    match name {
        "k9s-oxide" => Some((Tool::K9s, "k9s-oxide")),
        "k9s-o" | "k9so" => Some((Tool::K9s, "k9s-o")),
        "kubectl-oxide" => Some((Tool::Kubectl, "kubectl-oxide")),
        "ko-ctl" => Some((Tool::Kubectl, "ko-ctl")),
        "helm-oxide" => Some((Tool::Helm, "helm-oxide")),
        "h-o" => Some((Tool::Helm, "h-o")),
        "krew-oxide" => Some((Tool::Krew, "krew-oxide")),
        "k-o" => Some((Tool::Krew, "k-o")),
        _ => None,
    }
}

/// The tool a symlink/copy name invokes, if it is one of the
/// eight tool names (`k9s-oxide`, `k9s-o`, `kubectl-oxide`,
/// `ko-ctl`, `helm-oxide`, `h-o`, `krew-oxide`, `k-o`).
pub fn tool_for_name(name: &str) -> Option<Tool> {
    lookup(base_name(name)).map(|(tool, _)| tool)
}

/// Resolve an invocation from `argv[0]` + args. A tool name in
/// `argv[0]` wins; otherwise (`kube-oxide`, or a renamed copy) the
/// first argument may select the tool by symlink name or by
/// `k9s`/`kubectl`/`helm`/`krew`, bare/`--help` prints usage,
/// `--version` prints the kube-oxide version, and anything else
/// is forwarded to k9s-oxide unchanged.
pub fn resolve(argv0: &str, args: Vec<String>) -> Dispatch {
    if let Some((tool, name)) = lookup(base_name(argv0)) {
        return Dispatch::Tool(tool, name, args);
    }
    let Some((first, rest)) = args.split_first() else {
        return Dispatch::Usage;
    };
    let selected = lookup(first).or(match first.as_str() {
        "k9s" => Some((Tool::K9s, "k9s-oxide")),
        "kubectl" => Some((Tool::Kubectl, "kubectl-oxide")),
        "helm" => Some((Tool::Helm, "helm-oxide")),
        "krew" => Some((Tool::Krew, "krew-oxide")),
        _ => None,
    });
    if let Some((tool, name)) = selected {
        return Dispatch::Tool(tool, name, rest.to_vec());
    }
    if args.len() == 2 && first == "help" && matches!(rest[0].as_str(), "-h" | "--help" | "help") {
        return Dispatch::Usage;
    }
    if args.len() == 1 {
        match first.as_str() {
            "-h" | "--help" | "help" => return Dispatch::Usage,
            "-V" | "--version" => return Dispatch::Version,
            _ => {}
        }
    }
    Dispatch::Tool(Tool::K9s, "k9s-oxide", args)
}

fn usage() -> String {
    format!(
        "\
kube-oxide {} — k9s, kubectl, Helm, and Krew in one binary

Usage: kube-oxide <tool> [args...]
       kube-oxide [k9s-oxide args...]  (defaults to k9s-oxide)

Tools:
  k9s       k9s-oxide / k9s-o       k9s terminal UI
  kubectl   kubectl-oxide / ko-ctl  kubectl port
  helm      helm-oxide / h-o        Helm port
  krew      krew-oxide / k-o        Krew plugin manager

Symlink or copy this binary under any tool name above to invoke
that tool directly, e.g. `ln -s kube-oxide k9s-o`.
`cargo install kube-oxide` installs only this binary; release
tarballs, Homebrew, and Docker also create the symlinks.
",
        env!("CARGO_PKG_VERSION")
    )
}

/// Run the resolved tool, returning the process exit code.
pub async fn run() -> i32 {
    // args_os + lossy: env::args() panics on a non-UTF8 argument
    // (e.g. a filename in a legacy encoding passed to kubectl).
    let mut argv = std::env::args_os();
    let argv0 = argv
        .next()
        .map(|a| a.to_string_lossy().into_owned())
        .unwrap_or_default();
    let args: Vec<String> = argv.map(|a| a.to_string_lossy().into_owned()).collect();
    match resolve(&argv0, args) {
        Dispatch::Usage => {
            print!("{}", usage());
            0
        }
        Dispatch::Version => {
            println!("kube-oxide {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Dispatch::Tool(Tool::K9s, name, args) => match crate::tui::run(name, args).await {
            Ok(()) => 0,
            Err(e) => {
                if let Some(code) = crate::util::exit_code_of(&e) {
                    return code;
                }
                eprintln!(
                    "Error: {}",
                    crate::ui::clean_lines(&crate::util::format_api_error(&format!("{e:#}")))
                );
                1
            }
        },
        Dispatch::Tool(Tool::Kubectl, _, args) => crate::kubectl::run(args).await,
        Dispatch::Tool(Tool::Helm, _, args) => crate::helm::run(args).await,
        Dispatch::Tool(Tool::Krew, _, args) => crate::krew::run(args).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(argv0: &str, args: &[&str]) -> (Tool, &'static str, Vec<String>) {
        match resolve(argv0, args.iter().map(|s| s.to_string()).collect()) {
            Dispatch::Tool(tool, name, args) => (tool, name, args),
            other => panic!("expected Tool dispatch, got {other:?}"),
        }
    }

    #[test]
    fn dispatch_by_argv0_all_eight_names() {
        for (argv0, want, name) in [
            ("k9s-oxide", Tool::K9s, "k9s-oxide"),
            ("/usr/local/bin/k9s-o", Tool::K9s, "k9s-o"),
            ("kubectl-oxide", Tool::Kubectl, "kubectl-oxide"),
            ("ko-ctl.exe", Tool::Kubectl, "ko-ctl"),
            ("helm-oxide", Tool::Helm, "helm-oxide"),
            ("h-o", Tool::Helm, "h-o"),
            ("krew-oxide", Tool::Krew, "krew-oxide"),
            (r"C:\bin\k-o.exe", Tool::Krew, "k-o"),
        ] {
            let (got, got_name, args) = tool(argv0, &["version"]);
            assert_eq!((got, got_name), (want, name), "argv0={argv0}");
            assert_eq!(args, vec!["version".to_string()]);
            assert_eq!(tool_for_name(argv0), Some(want));
        }
    }

    #[test]
    fn legacy_k9so_alias_canonicalizes_to_k9s_o() {
        // Pre-rename symlinks/selectors keep working.
        let (got, name, _) = tool("/usr/local/bin/k9so", &["version"]);
        assert_eq!((got, name), (Tool::K9s, "k9s-o"));
        assert_eq!(tool_for_name("k9so"), Some(Tool::K9s));
        let (got, name, _) = tool("kube-oxide", &["k9so", "--demo"]);
        assert_eq!((got, name), (Tool::K9s, "k9s-o"));
    }

    #[test]
    fn dispatch_by_kube_oxide_selector() {
        for (selector, want, name) in [
            ("k9s", Tool::K9s, "k9s-oxide"),
            ("k9s-oxide", Tool::K9s, "k9s-oxide"),
            ("k9s-o", Tool::K9s, "k9s-o"),
            ("kubectl", Tool::Kubectl, "kubectl-oxide"),
            ("kubectl-oxide", Tool::Kubectl, "kubectl-oxide"),
            ("ko-ctl", Tool::Kubectl, "ko-ctl"),
            ("helm", Tool::Helm, "helm-oxide"),
            ("helm-oxide", Tool::Helm, "helm-oxide"),
            ("h-o", Tool::Helm, "h-o"),
            ("krew", Tool::Krew, "krew-oxide"),
            ("krew-oxide", Tool::Krew, "krew-oxide"),
            ("k-o", Tool::Krew, "k-o"),
        ] {
            let (got, got_name, args) = tool("kube-oxide", &[selector, "--demo"]);
            assert_eq!((got, got_name), (want, name), "selector={selector}");
            assert_eq!(args, vec!["--demo".to_string()]);
        }
        // Forwarded args keep flags and values verbatim.
        let (_, _, args) = tool("kube-oxide", &["k9s", "--demo", "-A"]);
        assert_eq!(args, vec!["--demo".to_string(), "-A".to_string()]);
    }

    #[test]
    fn kube_oxide_defaults_and_usage() {
        assert_eq!(resolve("kube-oxide", vec![]), Dispatch::Usage);
        for arg in ["-h", "--help", "help"] {
            assert_eq!(resolve("kube-oxide", vec![arg.into()]), Dispatch::Usage);
        }
        // `help --help` is usage, not an unrecognized subcommand (#132).
        for arg in ["-h", "--help", "help"] {
            assert_eq!(
                resolve("kube-oxide", vec!["help".into(), arg.into()]),
                Dispatch::Usage
            );
        }
        for arg in ["-V", "--version"] {
            assert_eq!(resolve("kube-oxide", vec![arg.into()]), Dispatch::Version);
        }
        // No selector: forwarded to k9s-oxide unchanged.
        let (got, name, args) = tool("kube-oxide", &["--demo", "pulse"]);
        assert_eq!((got, name), (Tool::K9s, "k9s-oxide"));
        assert_eq!(args, vec!["--demo".to_string(), "pulse".to_string()]);
        let (got, _, args) = tool("kube-oxide", &["version"]);
        assert_eq!(got, Tool::K9s);
        assert_eq!(args, vec!["version".to_string()]);
        // Renamed copy behaves like kube-oxide.
        let (got, _, _) = tool("renamed", &["helm", "list"]);
        assert_eq!(got, Tool::Helm);
        assert_eq!(resolve("renamed", vec![]), Dispatch::Usage);
    }
}
