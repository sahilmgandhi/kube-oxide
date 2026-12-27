// SPDX-License-Identifier: Apache-2.0
//! Shared CLI entry plumbing for kubectl/helm/krew (#33).
//!
//! Each tool has its own entry point and dispatch:
//! `crate::kubectl::run`, `crate::helm::run`, and
//! `crate::krew::run` (the `kubectl-oxide helm|krew`
//! subcommands delegate to the helm/krew dispatch with opts
//! prepared here, rather than re-entering `helm::run`, so
//! argument normalization — and its error messages — happen
//! exactly once). What stays shared lives here: runtime setup,
//! help/version handling, leading-global-flag reordering, flag
//! parsing (`crate::kubectl::opts`, the shared `GlobalOpts`
//! surface), per-command usage text, and exit-code mapping.

use crate::kubectl::{GlobalOpts, KNOWN_COMMANDS, KUBECTL_COMMANDS, parse_args_for};

/// Which tool an invocation belongs to. For kubectl the command
/// word is the first argument; for helm/krew it is implied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CliTool {
    Kubectl,
    Helm,
    Krew,
}

impl CliTool {
    /// Implied command word for helm/krew; `None` for kubectl,
    /// whose command comes from argv.
    fn implied_command(self) -> Option<&'static str> {
        match self {
            CliTool::Kubectl => None,
            CliTool::Helm => Some("helm"),
            CliTool::Krew => Some("krew"),
        }
    }
}

/// A normalized, parsed invocation ready for a tool's dispatch.
pub(crate) struct Prepared {
    /// Command word: the kubectl subcommand, or `helm`/`krew`.
    pub command: String,
    /// Normalized argv, command first for kubectl; for
    /// helm/krew the argv after the implied tool name (leading
    /// globals already moved after the subcommand, except for
    /// helm plugin dispatch where they stay in front).
    pub args: Vec<String>,
    pub opts: GlobalOpts,
}

/// Process setup every CLI tool needs before any TLS or output:
/// crypto provider (FIPS assert in fips builds) and SIGPIPE
/// default so `| head` dies quietly like kubectl. Idempotent:
/// entry points nest (the TUI's `kubectl` subcommand).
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

/// Shared pre-dispatch pipeline: runtime setup, `alpha`
/// handling (kubectl), help topics and `--help` anywhere before
/// `--`, `--version` shorthand, leading global flags moved
/// after the (sub)command, then strict flag parsing. Returns
/// `Err(exit_code)` when the invocation is already handled
/// (help/version printed) or is a usage error (message printed).
pub(crate) fn prepare(tool: CliTool, args: Vec<String>) -> Result<Prepared, i32> {
    // Before anything can open a TLS connection; in a `fips`
    // build this installs the aws-lc-rs provider and asserts
    // FIPS mode.
    if let Err(e) = install_runtime() {
        eprintln!("error: {e}");
        return Err(1);
    }
    let mut args = args;
    if tool == CliTool::Kubectl && args.first().map(|s| s.as_str()) == Some("alpha") {
        // `alpha --help`, `alpha help`, `alpha events --help`
        // print usage and exit 0, like every other command.
        let rest: Vec<&str> = args[1..].iter().map(|s| s.as_str()).collect();
        let help_topic: Option<Vec<String>> = match rest.as_slice() {
            ["--help" | "-h" | "help"] => Some(vec!["alpha".into()]),
            ["events" | "debug", "--help" | "-h"] => Some(vec![rest[0].into()]),
            ["help", topic @ ("events" | "debug")] => Some(vec![topic.to_string()]),
            _ => None,
        };
        if let Some(topic) = help_topic {
            return Err(if print_help_for(&topic) { 0 } else { 2 });
        }
        args.remove(0);
        match args.first().map(|s| s.as_str()) {
            Some("events") | Some("debug") => {}
            _ => {
                eprintln!("error: unknown alpha subcommand (events|debug)");
                return Err(2);
            }
        }
    }
    // --help/-h anywhere before `--` prints per-command usage
    // and exits 0 without contacting the API server (#29).
    prepare_help(tool, &mut args)?;
    // Global flags may precede the subcommand (kubectl
    // --context x get, helm-oxide --kube-context x list).
    // Reorder them after it so one parser handles both
    // positions.
    prepare_reorder(tool, &mut args)?;
    let command = match tool.implied_command() {
        Some(name) => name.to_string(),
        None => match args.first() {
            Some(command) => command.clone(),
            None => {
                print_help();
                return Err(0);
            }
        },
    };
    let rest: &[String] = match tool {
        CliTool::Kubectl => &args[1..],
        CliTool::Helm | CliTool::Krew => &args[..],
    };
    let opts = match parse_args_for(&command, rest) {
        Ok(opts) => {
            crate::kubectl::set_color_enabled(opts.color);
            opts
        }
        Err(e) => {
            eprintln!("{e}");
            return Err(2);
        }
    };
    Ok(Prepared {
        command,
        args,
        opts,
    })
}

fn prepare_help(tool: CliTool, args: &mut [String]) -> Result<(), i32> {
    {
        let help_flag = args
            .iter()
            .take_while(|a| a.as_str() != "--")
            .any(|a| matches!(a.as_str(), "--help" | "-h" | "--help=true"));
        if tool == CliTool::Kubectl && args.is_empty() {
            print_help();
            return Err(0);
        }
        // Bare `helm` / `krew` (standalone or as the kubectl
        // subcommand) prints help and exits 0, like upstream
        // (#105); an unknown flag still errors below.
        if args.is_empty()
            && let Some(name) = tool.implied_command()
        {
            print_help_for(&[name.to_string()]);
            return Err(0);
        }
        if tool == CliTool::Kubectl
            && args.len() == 1
            && matches!(args[0].as_str(), "helm" | "krew")
        {
            print_help_for(args);
            return Err(0);
        }
        // `help <topic>`; helm/krew topics are prefixed with
        // the tool name (`helm help template`, and likewise
        // `kubectl-oxide helm help template`).
        let help_at = if args.first().map(|s| s.as_str()) == Some("help") {
            Some(0)
        } else if tool == CliTool::Kubectl
            && matches!(args.first().map(|s| s.as_str()), Some("helm" | "krew"))
            && args.get(1).map(|s| s.as_str()) == Some("help")
        {
            Some(1)
        } else {
            None
        };
        if let Some(help_at) = help_at {
            let mut topic: Vec<String> = Vec::new();
            if let Some(name) = tool.implied_command() {
                topic.push(name.to_string());
            } else if help_at == 1 {
                topic.push(args[0].clone());
            }
            // `helm help --help` / `kubectl help -h` is root help,
            // not a topic named "--help" (#20).
            topic.extend(
                args[help_at + 1..]
                    .iter()
                    .filter(|a| !matches!(a.as_str(), "--help" | "-h" | "--help=true"))
                    .cloned(),
            );
            let shown = print_help_for(&topic)
                || (matches!(topic.first().map(|s| s.as_str()), Some("helm" | "krew"))
                    && topic.len() == 3
                    && print_help_for(&topic[..2]));
            return Err(if shown {
                0
            } else {
                eprintln!("error: unknown help topic \"{}\"", topic.join(" "));
                2
            });
        }
        if help_flag
            && (tool != CliTool::Kubectl
                || args[0].starts_with('-')
                || KNOWN_COMMANDS.contains(&args[0].as_str()))
        {
            let topic = help_topic_scan(tool, args);
            return Err(
                if print_help_for(&topic) || (topic.len() == 3 && print_help_for(&topic[..2])) {
                    0
                } else {
                    eprintln!("error: unknown help topic \"{}\"", topic.join(" "));
                    2
                },
            );
        }
        prepare_version(tool, args)?;
    }
    Ok(())
}

fn help_topic_scan(tool: CliTool, args: &[String]) -> Vec<String> {
    // Leading globals may precede the command word
    // (`-n default get --help` is get help, not root
    // help, #105): skip flags and their values.
    let mut topic: Vec<String> = Vec::new();
    if let Some(name) = tool.implied_command() {
        topic.push(name.to_string());
    }
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            break;
        }
        if arg.starts_with('-') && arg != "-" {
            let flag = arg.split('=').next().unwrap_or("");
            let optional_value = match flag {
                "--color" => Some(&["always", "never", "auto"][..]),
                "--dry-run" => Some(&["client", "server", "none", "true", "false"][..]),
                _ => None,
            };
            i += 1;
            if VALUE_GLOBALS.contains(&flag) && !arg.contains('=') {
                match optional_value {
                    Some(values) => {
                        if args.get(i).is_some_and(|v| values.contains(&v.as_str())) {
                            i += 1;
                        }
                    }
                    None => i += 1,
                }
            }
            continue;
        }
        topic.push(arg.clone());
        // helm registry login / plugin list: 3 levels.
        let max = if matches!(topic[0].as_str(), "helm" | "krew") {
            3
        } else {
            1
        };
        if topic.len() == max {
            break;
        }
        i += 1;
    }
    topic
}

fn prepare_version(tool: CliTool, args: &mut [String]) -> Result<(), i32> {
    // `--version`/`-v` alone: helm/krew map it to their
    // `version` subcommand; kubectl prints its own. The
    // `kubectl-oxide helm --version` form maps likewise.
    match tool {
        CliTool::Helm | CliTool::Krew
            if args.len() == 1 && matches!(args[0].as_str(), "--version" | "-v") =>
        {
            args[0] = "version".into();
        }
        CliTool::Kubectl
            if args.len() == 2
                && matches!(args[0].as_str(), "helm" | "krew")
                && matches!(args[1].as_str(), "--version" | "-v") =>
        {
            args[1] = "version".into();
        }
        CliTool::Kubectl if args.len() == 1 && matches!(args[0].as_str(), "--version" | "-v") => {
            println!("kubectl-oxide {}", env!("CARGO_PKG_VERSION"));
            return Err(0);
        }
        _ => {}
    }
    Ok(())
}

/// Global flags that take a separate value token.
const VALUE_GLOBALS: &[&str] = &[
    "-n",
    "--namespace",
    "-o",
    "--output",
    "-l",
    "--selector",
    "--field-selector",
    "--sort-by",
    "--context",
    "--kube-context",
    "--kubeconfig",
    "--cluster",
    "--user",
    "--as",
    "--as-group",
    "--token",
    "--token-file",
    "--request-timeout",
    "--v",
    "-v",
    "--certificate-authority",
    "--client-certificate",
    "--client-key",
    "--as-uid",
    "--cache-dir",
    "--tls-server-name",
    "--server",
    "-s",
    "--color",
    "--dry-run",
    "-f",
    "--filename",
];

fn prepare_reorder(tool: CliTool, args: &mut Vec<String>) -> Result<(), i32> {
    {
        // `kubectl-oxide helm|krew ...`: the tool word is the
        // command, so leading globals are scanned after it.
        let prefix = if tool == CliTool::Kubectl
            && matches!(args.first().map(|s| s.as_str()), Some("helm" | "krew"))
        {
            1
        } else {
            0
        };
        let mut leading: Vec<String> = Vec::new();
        let mut idx = prefix;
        while idx < args.len() && args[idx].starts_with('-') && args[idx] != "-" {
            let flag = args[idx].split('=').next().unwrap_or("").to_string();
            leading.push(args[idx].clone());
            idx += 1;
            if VALUE_GLOBALS.contains(&flag.as_str()) && !leading.last().unwrap().contains('=') {
                let needs_value = flag != "--color" && flag != "--dry-run";
                match args.get(idx) {
                    Some(value)
                        if !(flag == "--color"
                            && !matches!(value.as_str(), "always" | "never" | "auto"))
                            && !(flag == "--dry-run"
                                && !matches!(
                                    value.as_str(),
                                    "client" | "server" | "none" | "true" | "false"
                                )) =>
                    {
                        if needs_value
                            && value.starts_with('-')
                            && value.len() > 1
                            && !value[1..].starts_with(|c: char| c.is_ascii_digit())
                        {
                            eprintln!("error: flag {flag} needs a value");
                            return Err(2);
                        }
                        leading.push(value.clone());
                        idx += 1;
                    }
                    _ if needs_value => {
                        eprintln!("error: flag {flag} needs a value");
                        return Err(2);
                    }
                    _ => {}
                }
            }
        }
        // Helm plugin dispatch: leading globals belong to helm
        // (e.g. `helm -n prod <plugin>` sets HELM_NAMESPACE)
        // and must not be reordered after the plugin name,
        // where they would become plugin args.
        let helm_plugin = (tool == CliTool::Helm
            || (tool == CliTool::Kubectl && args.first().map(|s| s.as_str()) == Some("helm")))
            && args.get(idx).is_some_and(|sub| {
                !crate::helm::cli::HELM_BUILTIN_SUBCOMMANDS.contains(&sub.as_str())
            });
        if !leading.is_empty() && (!helm_plugin || idx >= args.len()) {
            if idx >= args.len() {
                eprintln!(
                    "error: missing command (flags given: {})",
                    leading.join(" ")
                );
                return Err(2);
            }
            let mut reordered: Vec<String> = args[..prefix].to_vec();
            reordered.push(args[idx].clone());
            reordered.extend(leading);
            reordered.extend_from_slice(&args[idx + 1..]);
            *args = reordered;
        }
    }
    Ok(())
}

/// Map a dispatch result to a process exit code: typed exit
/// errors pass through, usage-shaped errors exit 2, everything
/// else 1, with the message cleaned for the terminal.
pub(crate) fn finish(result: anyhow::Result<()>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            if let Some(code) = crate::util::exit_code_of(&e) {
                return code;
            }
            let message = e.to_string();
            eprintln!(
                "{}",
                crate::ui::clean_lines(&crate::util::format_api_error(&message))
            );
            if message.starts_with("error: unknown")
                || message.starts_with("error: flag")
                || message.contains("needs a value")
            {
                2
            } else {
                1
            }
        }
    }
}

pub(crate) fn print_help() {
    print_help_for(&[]);
}

/// Per-command usage (#29): `help <cmd>`, `<cmd> --help`,
/// `helm help <sub>`, `krew help <sub>` all print the specific
/// usage offline. Returns false for an unknown topic.
pub(crate) fn print_help_for(topic: &[String]) -> bool {
    let usage = match topic {
        [] => {
            let prog = std::env::args()
                .next()
                .as_deref()
                .map(|a| {
                    std::path::Path::new(a)
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "kubectl-oxide".into())
                })
                .unwrap_or_else(|| "kubectl-oxide".into());
            println!("{prog} controls the Kubernetes cluster manager (Rust port of kubectl).\n");
            println!("Commands:");
            for cmd in KUBECTL_COMMANDS {
                println!("  {cmd}");
            }
            println!("  helm, krew (also the helm-oxide / krew-oxide symlink names)");
            println!(
                "\nGlobal flags: -n/--namespace, -A/--all-namespaces, -o/--output, -l/--selector, --context/--kube-context, --kubeconfig, --cluster, --user, --as, --as-group, --as-uid, --token, --token-file, --server, --insecure-skip-tls-verify, --certificate-authority, --client-certificate, --client-key, --tls-server-name, --request-timeout, --cache-dir, -v/--v, --color"
            );
            println!("Run `{prog} help <command>` for command usage.");
            return true;
        }
        [cmd] => match help_usage_cmd_a(cmd)
            .or_else(|| help_usage_cmd_b(cmd).or_else(|| help_usage_cmd_c(cmd)))
        {
            Some(Some(usage)) => usage,
            Some(None) => return true,
            None => return false,
        },
        [cmd, sub] if cmd == "helm" => match help_usage_helm(sub) {
            Some(usage) => usage,
            None => return false,
        },
        [cmd, sub, nested] if cmd == "helm" => match help_usage_helm_nested(sub, nested) {
            Some(usage) => usage,
            None => return false,
        },
        [cmd, sub] if cmd == "krew" => match help_usage_krew(sub) {
            Some(usage) => usage,
            None => return false,
        },
        _ => return false,
    };
    println!("Usage: {usage}");
    println!("\nGlobal flags may appear before or after the command. Unknown flags are errors.");
    true
}

fn help_usage_helm(sub: &str) -> Option<&'static str> {
    Some(match sub {
        "template" => {
            "helm template [RELEASE] CHART [--generate-name] [-f VALUES] [--set K=V] [--show-only FILE] [--output-dir DIR] [--include-crds] [--skip-tests] [--version V] [--kube-version V]"
        }
        "lint" => "helm lint CHART [-f VALUES] [--set K=V] [--strict] [--with-subcharts] [--quiet]",
        "show" => "helm show chart|values|readme|crds|all CHART [--version V]",
        "install" => {
            "helm install RELEASE CHART [-n NS] [--create-namespace] [--generate-name] [--replace] [-f VALUES] [--set K=V] [--wait] [--wait-for-jobs] [--atomic] [--timeout S] [--dry-run] [--no-hooks] [--skip-crds] [--description TEXT] [--post-renderer CMD] [--cleanup-on-fail] [--force] [--take-ownership] [--history-max N]"
        }
        "upgrade" => {
            "helm upgrade RELEASE CHART [--install] [--reuse-values] [--reset-values] [--reset-then-reuse-values] [-f VALUES] [--set K=V] [--wait] [--wait-for-jobs] [--atomic] [--timeout S] [--dry-run] [--no-hooks] [--skip-crds] [--description TEXT] [--post-renderer CMD] [--cleanup-on-fail] [--force] [--take-ownership] [--history-max N]"
        }
        "uninstall" => {
            "helm uninstall RELEASE [-n NS] [--keep-history] [--description TEXT] [--cascade background|foreground|orphan] [--wait] [--timeout S] [--no-hooks] [--dry-run]"
        }
        "list" | "ls" => {
            "helm list [-n NS] [-A] [-a] [-f REGEX] [-d] [-m N] [--offset N] [-r] [--pending|--failed|--deployed|--superseded|--uninstalled] [-o json|yaml]"
        }
        "history" => "helm history RELEASE [-n NS] [--max N] [-o json|yaml]",
        "status" => {
            "helm status RELEASE [-n NS] [--revision N] [--show-desc] [--show-resources] [-o json|yaml]"
        }
        "get" => {
            "helm get manifest|values|notes|hooks|metadata|all RELEASE [--all] [--revision N] [-o json|yaml]"
        }
        "rollback" => {
            "helm rollback RELEASE [REVISION] [--no-hooks] [--cleanup-on-fail] [--recreate-pods] [--wait] [--force] [--history-max N] [--timeout S]"
        }
        "repo" => {
            "helm repo add NAME URL [--force-update] [--username U] [--password P] [--plain-http] | list | update | remove NAME | index DIR [--url URL] [--merge FILE]"
        }
        "search" => {
            "helm search repo KEYWORD [--versions] [--version V] [--regexp] [--devel] [-o json|yaml]"
        }
        "package" => {
            "helm package CHART [-d DIR] [--version V] [--app-version V] [--dependency-update]"
        }
        "pull" => {
            "helm pull CHART [--version V] [-d DIR] [--untar] [--untardir DIR] [--plain-http] [--username U] [--password P]"
        }
        "push" => {
            "helm push CHART.tgz oci://HOST[/REPO] [--plain-http] [--ca-file FILE] [--cert-file FILE] [--key-file FILE] [--insecure-skip-tls-verify]"
        }
        "create" => "helm create NAME",
        "env" => "helm env",
        "dependency" | "dependencies" => "helm dependency list|update|build CHART",
        "test" => "helm test RELEASE [-n NS] [--filter name=TEST] [--logs] [--timeout S]",
        "registry" => {
            "helm registry login|logout HOST [-u USER] [-p PASSWORD] [--password-stdin] [--plain-http] [--insecure] [--ca-file FILE] [--cert-file FILE] [--key-file FILE]"
        }
        "plugin" => "helm plugin list | install SOURCE | uninstall NAME... | update [NAME...]",
        "verify" => "helm verify CHART.tgz [--keyring FILE]",
        "version" => "helm version [--short] [--template TEMPLATE]",
        "completion" => "helm completion bash|zsh|fish",
        "help" => "helm help [subcommand]",
        _ => return None,
    })
}

fn help_usage_helm_nested(sub: &str, nested: &str) -> Option<&'static str> {
    Some(match (sub, nested) {
        ("registry", "login") => {
            "helm registry login HOST [-u USER] [-p PASSWORD] [--password-stdin] [--plain-http] [--insecure] [--ca-file FILE] [--cert-file FILE] [--key-file FILE]"
        }
        ("registry", "logout") => {
            "helm registry logout HOST [--insecure] [--ca-file FILE] [--cert-file FILE] [--key-file FILE]"
        }
        ("plugin", "list") => "helm plugin list",
        ("plugin", "install") => "helm plugin install SOURCE",
        ("plugin", "uninstall") => "helm plugin uninstall NAME...",
        ("plugin", "update") => "helm plugin update [NAME...]",
        ("repo", "add") => {
            "helm repo add NAME URL [--force-update] [--username U] [--password P] [--plain-http]"
        }
        ("repo", "index") => "helm repo index DIR [--url URL] [--merge FILE]",
        ("repo", "list") => "helm repo list",
        ("repo", "update") => "helm repo update [REPO...]",
        ("repo", "remove") => "helm repo remove NAME...",
        ("dependency", "list") => "helm dependency list [CHART]",
        ("dependency", "update") => {
            "helm dependency update [CHART] [--skip-refresh] [--verify] [--username U] [--password P] [--keyring FILE]"
        }
        ("dependency", "build") => {
            "helm dependency build [CHART] [--skip-refresh] [--verify] [--username U] [--password P] [--keyring FILE]"
        }
        ("search", "repo") => {
            "helm search repo [KEYWORD] [--versions] [--version V] [--regexp] [--devel] [-o json|yaml]"
        }
        ("search", "hub") => "helm search hub [KEYWORD] [-o json|yaml]",
        _ => return None,
    })
}

fn help_usage_krew(sub: &str) -> Option<&'static str> {
    Some(match sub {
        "index" => "krew index list | add NAME URL | remove NAME",
        "update" => "krew update",
        "search" => "krew search [KEYWORD]",
        "info" => "krew info PLUGIN",
        "list" => "krew list",
        "install" => "krew install PLUGIN",
        "uninstall" => "krew uninstall PLUGIN",
        "upgrade" => "krew upgrade [PLUGIN...]",
        "version" => "krew version",
        "help" => "krew help [subcommand]",
        _ => return None,
    })
}

fn help_usage_cmd_a(cmd: &str) -> Option<Option<&'static str>> {
    Some(Some(match cmd {
        "get" => {
            "get TYPE [NAME...] | get -f FILE|-|DIR|URL|GLOB [-R] | get -k DIR [-o json|yaml|wide|name|jsonpath=...] [-l selector] [-A] [-w] [--sort-by field] [--show-labels] [--no-headers] [--ignore-not-found]"
        }
        "describe" => {
            "describe TYPE [NAME...] | describe -f FILE|-|DIR|URL|GLOB [-R] | describe -k DIR"
        }
        "create" => {
            "create -f FILE | create namespace|configmap|secret|serviceaccount|deployment|job|cronjob|service|token NAME [flags]"
        }
        "apply" => {
            "apply -f FILE|-k DIR [--server-side] [--prune -l selector|--prune --all] [--prune-allowlist group/version/kind] [--force] [--force-conflicts] [--field-manager NAME] [-R] [--dry-run=client|server]"
        }
        "delete" => {
            "delete TYPE NAME... | delete -f FILE|-|DIR|URL|GLOB [-R] | delete -k DIR [--all] [-l selector] [--cascade background|foreground|orphan] [--wait[=false]] [--timeout DURATION] [--force] [--grace-period N] [-o name|json|yaml|jsonpath=...] [--ignore-not-found] [--dry-run=client|server]"
        }
        "edit" => "edit TYPE NAME",
        "patch" => "patch TYPE NAME -p PATCH [--type strategic|merge|json]",
        "replace" => "replace -f FILE [--force]",
        "scale" => "scale TYPE NAME --replicas N",
        "rollout" => {
            "rollout status|history|restart|pause|resume|undo TYPE NAME [--timeout S] [--to-revision N]"
        }
        "set" => "set image|env|resources TYPE NAME [KEY=VALUE...] [--limits L] [--requests R]",
        "expose" => {
            "expose TYPE NAME --port P [--target-port P] [--type ClusterIP|NodePort|LoadBalancer] [--name NAME]"
        }
        "run" => {
            "run NAME --image IMAGE [--restart Always|OnFailure|Never] [--port P] [--command] [-- CMD...]"
        }
        "autoscale" => "autoscale TYPE NAME --min N --max N [--cpu-percent N]",
        "wait" => "wait TYPE NAME --for=condition=Ready|delete|jsonpath=... [--timeout S]",
        "diff" => {
            "diff -f FILE|-k DIR [-R] [--server-side] [--force-conflicts] [--field-manager NAME]"
        }
        "label" => "label TYPE NAME KEY=VALUE... [--overwrite]",
        "annotate" => "annotate TYPE NAME KEY=VALUE... [--overwrite]",
        "logs" => {
            "logs POD [-c CONTAINER] [--all-containers] [-f] [-p] [--tail N] [--since S] [--timestamps] [--prefix] [-l selector]"
        }
        "exec" => "exec POD [-c CONTAINER] [-i] [-t] -- CMD...",
        "attach" => "attach POD [-c CONTAINER] [-i] [-t]",
        "port-forward" => "port-forward TYPE/NAME [LOCAL:]REMOTE... [--address ADDR]",
        "cp" => "cp SRC DST [-c CONTAINER]  (pod path: [NS/]POD:/path)",
        "stern" => {
            "stern QUERY [-c CONTAINER-REGEX] [-l selector] [--tail N] [--since S] [--timestamps] [--include RE] [--exclude RE] [--no-follow]"
        }
        "tree" => "tree TYPE NAME",
        "capacity" => "capacity [--util] [--pods] [-o json]",
        "ctx" => "ctx [CONTEXT|-] [-d CONTEXT...] [-u] [-c] [NEW=OLD]",
        "ns" => "ns [NAMESPACE|-] [-u] [-c]",
        "popeye" => "popeye [-A] [-o json|yaml]",
        "conform" | "validate" => {
            "conform FILE... [-f FILE] [-o json] [-summary] [-ignore-missing-schemas] [--kubernetes-version V] [--live]"
        }
        "kubecm" => "kubecm merge FILE... [-f FILE] [-o OUTPUT]",
        "alpha" => "alpha events|debug ...",
        "debug" => "debug POD|node/NODE [--image IMAGE] [-c CONTAINER] [-i] [-t] [-- CMD...]",
        "proxy" => "proxy [--port P] [--address ADDR]",
        "top" => "top pods|nodes [-A]",
        "events" => "events [-A] [-w]",
        "explain" => "explain TYPE[.FIELD...] [--recursive]",
        "api-resources" => {
            "api-resources [-o wide|name|json|yaml] [--api-group GROUP] [--namespaced[=true|false]] [--verbs list,get] [--categories all] [--sort-by=name|kind] [--cached=false] [--no-headers]"
        }
        "api-versions" => "api-versions",
        "cluster-info" => "cluster-info",
        "version" => "version [--client]",
        "auth" => "auth can-i VERB RESOURCE | auth can-i --list | auth whoami",
        "cordon" => "cordon NODE...",
        "uncordon" => "uncordon NODE...",
        _ => return None,
    }))
}

fn help_usage_cmd_b(cmd: &str) -> Option<Option<&'static str>> {
    Some(Some(match cmd {
        "drain" => {
            "drain NODE [--ignore-daemonsets] [--delete-emptydir-data] [--force] [--timeout S] [--grace-period N] [--disable-eviction] [--pod-selector SEL] [--skip-wait-for-delete-timeout N] [-l SEL]"
        }
        "taint" => "taint NODE KEY=VALUE:EFFECT... [--overwrite]",
        "certificate" => "certificate approve|deny CSR...",
        "config" => {
            "config view [--minify] [--flatten] [--raw] | current-context | get-contexts | use-context NAME | set-context NAME [--current] | delete-context NAME | rename-context OLD NEW | set-cluster NAME --server URL | set-credentials NAME | unset PATH"
        }
        "completion" => "completion bash|zsh|fish",
        "kustomize" => "kustomize DIR",
        "helm" => {
            println!("helm-oxide: the Kubernetes package manager (Rust port of Helm).\n");
            println!("Commands:");
            for c in [
                "template",
                "lint",
                "show",
                "install",
                "upgrade",
                "uninstall",
                "list",
                "history",
                "status",
                "get",
                "rollback",
                "repo",
                "search",
                "package",
                "pull",
                "push",
                "create",
                "env",
                "dependency",
                "test",
                "registry",
                "plugin",
                "verify",
                "version",
                "completion",
            ] {
                println!("  {c}");
            }
            let plugins = crate::helm::cli::list_plugins(&crate::helm::cli::helm_plugins_dir());
            if !plugins.is_empty() {
                println!("\nPlugins:");
                for (meta, _) in &plugins {
                    println!(
                        "  {}{}",
                        meta.name,
                        if meta.description.is_empty() {
                            String::new()
                        } else {
                            format!(" - {}", crate::ui::clean_text(&meta.description))
                        }
                    );
                }
            }
            println!("\nRun `helm-oxide help <command>` for command usage.");
            return Some(None);
        }
        _ => return None,
    }))
}

fn help_usage_cmd_c(cmd: &str) -> Option<Option<&'static str>> {
    Some(Some(match cmd {
        "krew" => {
            println!("krew-oxide: kubectl plugin manager (Rust port of Krew).\n");
            println!("Commands:");
            for c in [
                "index",
                "update",
                "search",
                "info",
                "list",
                "install",
                "uninstall",
                "upgrade",
                "version",
            ] {
                println!("  {c}");
            }
            println!("\nRun `krew-oxide help <command>` for command usage.");
            return Some(None);
        }
        "plugin" => "plugin list",
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prep(tool: CliTool, args: &[&str]) -> Result<Prepared, i32> {
        prepare(tool, args.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn helm_version_shorthand_and_leading_globals() {
        let p = prep(CliTool::Helm, &["--version"]).unwrap();
        assert_eq!(p.command, "helm");
        assert_eq!(p.args, vec!["version"]);
        let p = prep(CliTool::Helm, &["-n", "foo", "list"]).unwrap();
        assert_eq!(p.args, vec!["list", "-n", "foo"]);
        assert_eq!(p.opts.namespace.as_deref(), Some("foo"));
    }

    #[test]
    fn help_help_flag_is_root_help() {
        // #20: `helm help --help` etc. print help, exit 0.
        for (tool, args) in [
            (CliTool::Helm, vec!["help", "--help"]),
            (CliTool::Krew, vec!["help", "-h"]),
            (CliTool::Kubectl, vec!["help", "--help"]),
            (CliTool::Kubectl, vec!["helm", "help", "--help"]),
        ] {
            assert_eq!(prep(tool, &args).err(), Some(0), "{args:?}");
        }
    }

    #[test]
    fn helm_plugin_globals_stay_in_front() {
        // Plugin dispatch: leading globals belong to helm and
        // must not move after the plugin name.
        let p = prep(CliTool::Helm, &["-n", "prod", "myplugin", "--flag"]).unwrap();
        assert_eq!(p.args, vec!["-n", "prod", "myplugin", "--flag"]);
        assert_eq!(p.opts.namespace.as_deref(), Some("prod"));
    }

    #[test]
    fn krew_version_shorthand_and_unknown_flag() {
        let p = prep(CliTool::Krew, &["-v"]).unwrap();
        assert_eq!(p.command, "krew");
        assert_eq!(p.args, vec!["version"]);
        assert_eq!(prep(CliTool::Krew, &["--bogus-flag-xyz"]).err(), Some(2));
        assert_eq!(prep(CliTool::Helm, &["--bogus-flag-xyz"]).err(), Some(2));
        assert_eq!(prep(CliTool::Kubectl, &["--bogus-flag-xyz"]).err(), Some(2));
    }

    #[test]
    fn kubectl_helm_krew_prepare_for_delegation() {
        // `kubectl-oxide helm --version` maps to the version
        // subcommand; globals before `helm` reorder after it,
        // globals after it scan as helm's leading globals.
        let p = prep(CliTool::Kubectl, &["helm", "--version"]).unwrap();
        assert_eq!(p.command, "helm");
        assert_eq!(p.args, vec!["helm", "version"]);
        let p = prep(CliTool::Kubectl, &["--context", "x", "helm", "list"]).unwrap();
        assert_eq!(p.command, "helm");
        assert_eq!(p.args, vec!["helm", "--context", "x", "list"]);
        assert_eq!(p.opts.context.as_deref(), Some("x"));
        let p = prep(CliTool::Kubectl, &["krew", "version"]).unwrap();
        assert_eq!(p.command, "krew");
        assert_eq!(p.args, vec!["krew", "version"]);
        // Missing command after the tool word is a usage error,
        // exactly like the standalone entry points.
        assert_eq!(
            prep(CliTool::Kubectl, &["helm", "--bogus-flag-xyz"]).err(),
            Some(2)
        );
    }

    #[test]
    fn bare_helm_krew_and_leading_global_help() {
        // #105: bare helm/krew prints help, exit 0.
        assert_eq!(prep(CliTool::Helm, &[]).err(), Some(0));
        assert_eq!(prep(CliTool::Krew, &[]).err(), Some(0));
        assert_eq!(prep(CliTool::Kubectl, &["helm"]).err(), Some(0));
        assert_eq!(prep(CliTool::Kubectl, &["krew"]).err(), Some(0));
        // Unknown flags still error.
        assert_eq!(prep(CliTool::Helm, &["--bogus-flag-xyz"]).err(), Some(2));
        // `-n default get --help` is get help (exit 0), and the
        // namespace value is not mistaken for the command word.
        assert_eq!(
            prep(CliTool::Kubectl, &["-n", "default", "get", "--help"]).err(),
            Some(0)
        );
        assert_eq!(
            prep(CliTool::Kubectl, &["--context", "get", "get", "--help"]).err(),
            Some(0)
        );
        assert_eq!(
            prep(CliTool::Helm, &["--debug", "template", "--help"]).err(),
            Some(0)
        );
        // exec with leading attached namespace reorders and parses.
        let p = prep(
            CliTool::Kubectl,
            &["-nprod", "exec", "pod", "--", "echo", "ok"],
        )
        .unwrap();
        assert_eq!(p.command, "exec");
        assert_eq!(p.opts.namespace.as_deref(), Some("prod"));
        assert_eq!(p.opts.after_dashdash, ["echo", "ok"]);
    }

    #[test]
    fn kubectl_connection_globals_126() {
        // #126: the 8 standard kubectl connection globals parse
        // before (space and `=` forms) and after the subcommand.
        let flags: &[(&[&str], &[&str])] = &[
            (&["--request-timeout", "10s"], &["--request-timeout=10s"]),
            (&["--v", "0"], &["--v=0"]),
            (&["-v", "0"], &["-v=0"]),
            (
                &["--certificate-authority", "ca.crt"],
                &["--certificate-authority=ca.crt"],
            ),
            (
                &["--client-certificate", "cert.pem"],
                &["--client-certificate=cert.pem"],
            ),
            (&["--client-key", "key.pem"], &["--client-key=key.pem"]),
            (&["--as-uid", "1234"], &["--as-uid=1234"]),
            (&["--cache-dir", "/tmp/cache"], &["--cache-dir=/tmp/cache"]),
            (
                &["--tls-server-name", "localhost"],
                &["--tls-server-name=localhost"],
            ),
        ];
        for (space, equals) in flags {
            for form in [space, equals] {
                let mut before: Vec<&str> = form.to_vec();
                before.extend(["get", "pods"]);
                let p = prep(CliTool::Kubectl, &before)
                    .unwrap_or_else(|rc| panic!("{before:?} rc={rc}"));
                assert_eq!(p.command, "get", "{before:?}");
                let mut after: Vec<&str> = vec!["get", "pods"];
                after.extend(form.iter());
                let p =
                    prep(CliTool::Kubectl, &after).unwrap_or_else(|rc| panic!("{after:?} rc={rc}"));
                assert_eq!(p.command, "get", "{after:?}");
                assert_eq!(p.opts.rest, ["pods"], "{after:?}");
            }
        }
        // All 8 together, both positions; fields populate.
        let all: Vec<&str> = flags
            .iter()
            .flat_map(|(space, _)| space.iter().copied())
            .collect();
        let mut before = all.clone();
        before.extend(["get", "pods"]);
        let mut after = vec!["get", "pods"];
        after.extend(all.iter());
        for args in [before, after] {
            let p = prep(CliTool::Kubectl, &args).unwrap();
            assert_eq!(p.opts.request_timeout.as_deref(), Some("10s"));
            assert_eq!(p.opts.verbosity.as_deref(), Some("0"));
            assert_eq!(p.opts.certificate_authority.as_deref(), Some("ca.crt"));
            assert_eq!(p.opts.client_certificate.as_deref(), Some("cert.pem"));
            assert_eq!(p.opts.client_key.as_deref(), Some("key.pem"));
            assert_eq!(p.opts.impersonate_uid.as_deref(), Some("1234"));
            assert_eq!(p.opts.cache_dir.as_deref(), Some("/tmp/cache"));
            assert_eq!(p.opts.tls_server_name.as_deref(), Some("localhost"));
        }
        // Leading globals before `get --help` still find get help,
        // and standalone `-v` still prints the version.
        for args in [
            &["--request-timeout", "10s", "get", "--help"][..],
            &["-v", "0", "get", "--help"][..],
            &["--cache-dir", "/tmp/cache", "get", "--help"][..],
            &["-v"][..],
        ] {
            assert_eq!(prep(CliTool::Kubectl, args).err(), Some(0), "{args:?}");
        }
    }

    #[test]
    fn finish_exit_codes() {
        assert_eq!(finish(Ok(())), 0);
        assert_eq!(
            finish(Err(anyhow::anyhow!("error: unknown command \"x\""))),
            2
        );
        assert_eq!(finish(Err(anyhow::anyhow!("boom"))), 1);
        assert_eq!(finish(Err(crate::util::ExitError(7).into())), 7);
    }
}
