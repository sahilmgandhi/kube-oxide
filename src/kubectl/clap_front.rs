// SPDX-License-Identifier: Apache-2.0
//! Clap front-end (#84).
//!
//! Every command's argv is parsed by a clap `Command` built from
//! the typed per-command structs in [`super::typed`]: local flags
//! are generated from the struct's clap definition, global flags
//! are added at every level of the subcommand tree (so they may
//! appear before or after the (sub)command, like kubectl/helm),
//! and unknown commands / helm plugins fall through clap external
//! subcommands verbatim.
//!
//! The result is the shared [`GlobalOpts`] surface: globals are
//! read from the clap matches, `rest` is reconstructed from the
//! matched local-flag/positional occurrences in argv order
//! (subcommand words first, local flags normalized to
//! `--long[=value]`), and `after_dashdash` is clap's `last`
//! positional. Typed dispatch (`GlobalOpts::typed`) is then built
//! from that, unchanged.
//!
//! A few pflag spellings clap cannot model directly are rewritten
//! before parsing (see `rewrite_args`): optional-value
//! `--color`/`--dry-run`/`--cascade` space forms, conform's
//! single-dash long flags, `-output`, and helm's
//! `-s FILE template` show-only form. Validation that is not
//! flag-shape (inapplicable globals, subcommand names, positional
//! arity, value semantics) stays in `opts::validate_globals` /
//! `opts::validate_args`, run after the clap parse.

use super::typed::*;
use super::*;
use clap::error::{ContextKind, ContextValue, ErrorKind};
use clap::{Arg, ArgAction, ArgMatches, Command, CommandFactory};

/// Global arg ids, shared by every command. Local args generated
/// from typed structs are filtered against these (the structs
/// flatten a common-args struct with the same ids).
const GLOBAL_IDS: &[&str] = &[
    "namespace",
    "all_namespaces",
    "output",
    "selector",
    "field_selector",
    "sort_by",
    "show_labels",
    "no_headers",
    "watch",
    "watch_only",
    "color",
    "show_managed_fields",
    "ignore_not_found",
    "filename",
    "dry_run",
    "context",
    "kubeconfig",
    "cluster",
    "user",
    "impersonate",
    "impersonate_groups",
    "token",
    "token_file",
    "insecure",
    "debug",
    "server",
    "request_timeout",
    "verbosity",
    "certificate_authority",
    "client_certificate",
    "client_key",
    "impersonate_uid",
    "cache_dir",
    "tls_server_name",
];

fn parse_bool_value(s: &str) -> Result<bool, String> {
    parse_bool("--flag", Some(s)).map_err(|_| format!("invalid boolean value \"{s}\""))
}

/// pflag bool flag: `--flag`, `--flag=true`, `--flag=false`
/// (space form does not consume the next token).
fn bool_arg(arg: Arg) -> Arg {
    let id = arg.get_id().clone();
    arg.action(ArgAction::Set)
        .overrides_with(id)
        .num_args(0..=1)
        .require_equals(true)
        .default_missing_value("true")
        .value_parser(clap::builder::ValueParser::new(parse_bool_value))
}

fn value_arg(arg: Arg) -> Arg {
    let id = arg.get_id().clone();
    let arg = arg.value_parser(clap::builder::ValueParser::string());
    if matches!(arg.get_action(), ArgAction::Append) {
        arg
    } else {
        // pflag: last occurrence wins.
        arg.action(ArgAction::Set).overrides_with(id)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum GlobalKind {
    Full,
    /// logs/stern: `-f` is --follow, --filename stays long-only
    /// (and is then rejected as inapplicable).
    FilenameLongOnly,
    /// helm: persistent `--debug` at every level (#105).
    Helm,
    /// helm template: --debug plus --server long-only.
    HelmTemplate,
    /// helm list: `-f` is --filter, --filename long-only.
    HelmList,
}

fn global_args(kind: GlobalKind) -> Vec<Arg> {
    let filename = Arg::new("filename")
        .long("filename")
        .action(ArgAction::Append);
    let filename = if matches!(kind, GlobalKind::FilenameLongOnly | GlobalKind::HelmList) {
        filename
    } else {
        filename.short('f')
    };
    let server = value_arg(Arg::new("server").long("server"));
    let server = if matches!(kind, GlobalKind::HelmTemplate) {
        server
    } else {
        server.short('s')
    };
    let mut args = vec![
        value_arg(Arg::new("namespace").short('n').long("namespace")),
        bool_arg(Arg::new("all_namespaces").short('A').long("all-namespaces")),
        value_arg(Arg::new("output").short('o').long("output")),
        value_arg(Arg::new("selector").short('l').long("selector")),
        value_arg(Arg::new("field_selector").long("field-selector")),
        value_arg(Arg::new("sort_by").long("sort-by")),
        bool_arg(Arg::new("show_labels").long("show-labels")),
        bool_arg(Arg::new("no_headers").long("no-headers")),
        bool_arg(Arg::new("watch").short('w').long("watch")),
        bool_arg(Arg::new("watch_only").long("watch-only")),
        // Optional value, `=` form only here; the space form is
        // rewritten to `=` form in rewrite_args.
        value_arg(Arg::new("color").long("color"))
            .num_args(0..=1)
            .require_equals(true)
            .default_missing_value("always"),
        bool_arg(Arg::new("show_managed_fields").long("show-managed-fields")),
        bool_arg(Arg::new("ignore_not_found").long("ignore-not-found")),
        filename,
        value_arg(Arg::new("dry_run").long("dry-run"))
            .num_args(0..=1)
            .require_equals(true)
            .default_missing_value("client"),
        value_arg(Arg::new("context").long("context").alias("kube-context")),
        value_arg(Arg::new("kubeconfig").long("kubeconfig")),
        value_arg(Arg::new("cluster").long("cluster")),
        value_arg(Arg::new("user").long("user")),
        value_arg(Arg::new("impersonate").long("as")),
        Arg::new("impersonate_groups")
            .long("as-group")
            .action(ArgAction::Append),
        value_arg(Arg::new("token").long("token")),
        value_arg(Arg::new("token_file").long("token-file")),
        bool_arg(Arg::new("insecure").long("insecure-skip-tls-verify")),
        server,
        // Standard kubectl connection globals (#126).
        value_arg(Arg::new("request_timeout").long("request-timeout")),
        value_arg(Arg::new("verbosity").short('v').long("v")),
        value_arg(Arg::new("certificate_authority").long("certificate-authority")),
        value_arg(Arg::new("client_certificate").long("client-certificate")),
        value_arg(Arg::new("client_key").long("client-key")),
        value_arg(Arg::new("impersonate_uid").long("as-uid")),
        value_arg(Arg::new("cache_dir").long("cache-dir")),
        value_arg(Arg::new("tls_server_name").long("tls-server-name")),
    ];
    if matches!(
        kind,
        GlobalKind::Helm | GlobalKind::HelmTemplate | GlobalKind::HelmList
    ) {
        args.push(bool_arg(Arg::new("debug").long("debug")));
    }
    args
}

/// Local flags for a command, generated from its typed struct:
/// everything in the struct's clap definition that is not a
/// global and not a positional.
fn local_args<T: CommandFactory>(command: &str, leaf_name: &str) -> Vec<Arg> {
    let cmd = T::command();
    let mut out = Vec::new();
    for arg in cmd.get_arguments() {
        let id = arg.get_id().as_str();
        if GLOBAL_IDS.contains(&id)
            || matches!(id, "args" | "resources" | "plugins" | "command_args")
        {
            continue;
        }
        let arg = arg.clone();
        // logs: `-f` is --follow (the typed struct omits the short
        // because its flattened common args claim `-f`).
        let arg = if (command == "logs" && id == "follow")
            || (command == "helm" && leaf_name == "list" && id == "filter")
        {
            arg.short('f')
        } else {
            arg
        };
        let is_bool =
            matches!(arg.get_action(), ArgAction::SetTrue) || matches!(id, "namespaced" | "wait");
        out.push(if is_bool {
            bool_arg(arg)
        } else {
            value_arg(arg)
        });
    }
    out
}

fn base_command(name: &'static str) -> Command {
    Command::new(name)
        .disable_help_flag(true)
        .disable_version_flag(true)
        .disable_help_subcommand(true)
        .allow_negative_numbers(true)
        .infer_long_args(false)
}

fn leaf<T: CommandFactory>(name: &'static str, command: &str, kind: GlobalKind) -> Command {
    base_command(name)
        .args(global_args(kind))
        .args(local_args::<T>(command, name))
        .arg(Arg::new("args").num_args(0..))
        .arg(
            Arg::new("after_dashdash")
                .last(true)
                .num_args(0..)
                .allow_hyphen_values(true),
        )
}

fn parent(name: &'static str, subs: Vec<Command>) -> Command {
    parent_kind(name, subs, GlobalKind::Full)
}

fn parent_kind(name: &'static str, subs: Vec<Command>, kind: GlobalKind) -> Command {
    base_command(name)
        .args(global_args(kind))
        .subcommands(subs)
        .allow_external_subcommands(true)
}

fn command_tree(command: &str) -> Command {
    if let Some(cmd) = command_tree_a(command) {
        return cmd;
    }
    if let Some(cmd) = command_tree_b(command) {
        return cmd;
    }
    if let Some(cmd) = command_tree_c(command) {
        return cmd;
    }
    if let Some(cmd) = command_tree_d(command) {
        return cmd;
    }
    let full = GlobalKind::Full;
    base_command("kubectl").args(global_args(full)).arg(
        Arg::new("args")
            .num_args(0..)
            .allow_hyphen_values(true)
            .trailing_var_arg(true),
    )
}

fn command_tree_a(command: &str) -> Option<Command> {
    let full = GlobalKind::Full;
    Some(match command {
        "get" => leaf::<GetArgs>("get", command, full),
        "describe" => leaf::<DescribeArgs>("describe", command, full),
        "create" => leaf::<CreateArgs>("create", command, full),
        "apply" => leaf::<ApplyArgs>("apply", command, full),
        "delete" => leaf::<DeleteArgs>("delete", command, full),
        "edit" => leaf::<EditArgs>("edit", command, full),
        "patch" => leaf::<PatchArgs>("patch", command, full),
        "replace" => leaf::<ReplaceArgs>("replace", command, full),
        "scale" => leaf::<ScaleArgs>("scale", command, full),
        "expose" => leaf::<ExposeArgs>("expose", command, full),
        "run" => leaf::<RunArgs>("run", command, full),
        "autoscale" => leaf::<AutoscaleArgs>("autoscale", command, full),
        "wait" => leaf::<WaitArgs>("wait", command, full),
        "diff" => leaf::<DiffArgs>("diff", command, full),
        "label" => leaf::<LabelArgs>("label", command, full),
        "annotate" => leaf::<AnnotateArgs>("annotate", command, full),
        "logs" => leaf::<LogsArgs>("logs", command, GlobalKind::FilenameLongOnly),
        "exec" => leaf::<ExecArgs>("exec", command, full),
        "attach" => leaf::<AttachArgs>("attach", command, full),
        "port-forward" => leaf::<PortForwardArgs>("port-forward", command, full),
        "cp" => leaf::<CpArgs>("cp", command, full),
        "stern" => leaf::<SternArgs>("stern", command, GlobalKind::FilenameLongOnly),
        "tree" => leaf::<TreeArgs>("tree", command, full),
        "capacity" => leaf::<CapacityArgs>("capacity", command, full),
        "ctx" => leaf::<CtxArgs>("ctx", command, full),
        "ns" => leaf::<NsArgs>("ns", command, full),
        "popeye" => leaf::<PopeyeArgs>("popeye", command, full),
        "conform" => leaf::<ConformArgs>("conform", command, full),
        "validate" => leaf::<ConformArgs>("validate", command, full),
        "debug" => leaf::<DebugArgs>("debug", command, full),
        "proxy" => leaf::<ProxyArgs>("proxy", command, full),
        "top" => leaf::<TopArgs>("top", command, full),
        "events" => leaf::<EventsArgs>("events", command, full),
        "explain" => leaf::<ExplainArgs>("explain", command, full),
        "api-resources" => leaf::<ApiResourcesArgs>("api-resources", command, full),
        "api-versions" => leaf::<ApiVersionsArgs>("api-versions", command, full),
        "cluster-info" => leaf::<ClusterInfoArgs>("cluster-info", command, full),
        "version" => leaf::<VersionArgs>("version", command, full),
        "cordon" => leaf::<CordonArgs>("cordon", command, full),
        "uncordon" => leaf::<UncordonArgs>("uncordon", command, full),
        "drain" => leaf::<DrainArgs>("drain", command, full),
        "taint" => leaf::<TaintArgs>("taint", command, full),
        "completion" => leaf::<CompletionArgs>("completion", command, full),
        "kustomize" => leaf::<KustomizeArgs>("kustomize", command, full),
        "plugin" => leaf::<PluginArgs>("plugin", command, full),
        "auth" => parent(
            "auth",
            vec![
                leaf::<AuthCanIArgs>("can-i", command, full),
                leaf::<AuthWhoamiArgs>("whoami", command, full),
                leaf::<AuthReconcileArgs>("reconcile", command, full),
            ],
        ),
        "certificate" => parent(
            "certificate",
            vec![
                leaf::<CertificateApproveArgs>("approve", command, full),
                leaf::<CertificateDenyArgs>("deny", command, full),
            ],
        ),
        "rollout" => parent(
            "rollout",
            vec![
                leaf::<RolloutStatusArgs>("status", command, full),
                leaf::<RolloutHistoryArgs>("history", command, full),
                leaf::<RolloutRestartArgs>("restart", command, full),
                leaf::<RolloutPauseArgs>("pause", command, full),
                leaf::<RolloutResumeArgs>("resume", command, full),
                leaf::<RolloutUndoArgs>("undo", command, full),
            ],
        ),
        _ => return None,
    })
}

fn command_tree_b(command: &str) -> Option<Command> {
    let full = GlobalKind::Full;
    Some(match command {
        "set" => parent(
            "set",
            vec![
                leaf::<SetImageArgs>("image", command, full),
                leaf::<SetEnvArgs>("env", command, full),
                leaf::<SetResourcesArgs>("resources", command, full),
                leaf::<SetSelectorArgs>("selector", command, full),
                leaf::<SetSubjectArgs>("subject", command, full),
                leaf::<SetServiceAccountArgs>("serviceaccount", command, full).alias("sa"),
            ],
        ),
        "config" => parent(
            "config",
            vec![
                leaf::<ConfigViewArgs>("view", command, full),
                leaf::<ConfigCurrentContextArgs>("current-context", command, full),
                leaf::<ConfigGetContextsArgs>("get-contexts", command, full),
                leaf::<ConfigUseContextArgs>("use-context", command, full),
                leaf::<ConfigSetContextArgs>("set-context", command, full),
                leaf::<ConfigDeleteContextArgs>("delete-context", command, full),
                leaf::<ConfigRenameContextArgs>("rename-context", command, full),
                leaf::<ConfigSetClusterArgs>("set-cluster", command, full),
                leaf::<ConfigSetCredentialsArgs>("set-credentials", command, full),
                leaf::<ConfigUnsetArgs>("unset", command, full),
                leaf::<ConfigGetClustersArgs>("get-clusters", command, full),
                leaf::<ConfigGetUsersArgs>("get-users", command, full),
                leaf::<ConfigSetArgs>("set", command, full),
                leaf::<ConfigDeleteClusterArgs>("delete-cluster", command, full),
                leaf::<ConfigDeleteUserArgs>("delete-user", command, full),
            ],
        ),
        "kubecm" => parent(
            "kubecm",
            vec![leaf::<KubecmMergeArgs>("merge", command, full)],
        ),
        _ => return None,
    })
}

fn command_tree_c(command: &str) -> Option<Command> {
    let full = GlobalKind::Helm;
    Some(match command {
        "helm" => parent_kind(
            "helm",
            vec![
                leaf::<HelmTemplateArgs>("template", command, GlobalKind::HelmTemplate),
                leaf::<HelmLintArgs>("lint", command, full),
                leaf::<HelmShowArgs>("show", command, full),
                leaf::<HelmInstallArgs>("install", command, full),
                leaf::<HelmUpgradeArgs>("upgrade", command, full),
                leaf::<HelmUninstallArgs>("uninstall", command, full),
                leaf::<HelmListArgs>("list", command, GlobalKind::HelmList).alias("ls"),
                leaf::<HelmHistoryArgs>("history", command, full),
                leaf::<HelmStatusArgs>("status", command, full),
                leaf::<HelmGetArgs>("get", command, full),
                leaf::<HelmRollbackArgs>("rollback", command, full),
                parent_kind(
                    "repo",
                    vec![
                        leaf::<HelmRepoAddArgs>("add", command, full),
                        leaf::<HelmRepoListArgs>("list", command, full),
                        leaf::<HelmRepoUpdateArgs>("update", command, full),
                        leaf::<HelmRepoRemoveArgs>("remove", command, full),
                        leaf::<HelmRepoIndexArgs>("index", command, full),
                    ],
                    GlobalKind::Helm,
                ),
                parent_kind(
                    "search",
                    vec![
                        leaf::<HelmSearchRepoArgs>("repo", command, full),
                        leaf::<HelmSearchHubArgs>("hub", command, full),
                    ],
                    GlobalKind::Helm,
                ),
                leaf::<HelmPackageArgs>("package", command, full),
                leaf::<HelmPullArgs>("pull", command, full),
                leaf::<HelmCreateArgs>("create", command, full),
                leaf::<HelmEnvArgs>("env", command, full),
                leaf::<HelmVersionArgs>("version", command, full),
                leaf::<HelmCompletionArgs>("completion", command, full),
                leaf::<HelmHelpArgs>("help", command, full),
                parent_kind(
                    "dependency",
                    vec![
                        leaf::<HelmDependencyListArgs>("list", command, full),
                        leaf::<HelmDependencyUpdateArgs>("update", command, full),
                        leaf::<HelmDependencyBuildArgs>("build", command, full),
                    ],
                    GlobalKind::Helm,
                )
                .alias("dependencies"),
                leaf::<HelmTestArgs>("test", command, full),
                parent_kind(
                    "registry",
                    vec![
                        leaf::<HelmRegistryLoginArgs>("login", command, full),
                        leaf::<HelmRegistryLogoutArgs>("logout", command, full),
                    ],
                    GlobalKind::Helm,
                ),
                parent_kind(
                    "plugin",
                    vec![
                        leaf::<HelmPluginInstallArgs>("install", command, full),
                        leaf::<HelmPluginListArgs>("list", command, full),
                        leaf::<HelmPluginUninstallArgs>("uninstall", command, full),
                        leaf::<HelmPluginUpdateArgs>("update", command, full),
                    ],
                    GlobalKind::Helm,
                ),
                leaf::<HelmVerifyArgs>("verify", command, full),
            ],
            GlobalKind::Helm,
        ),
        _ => return None,
    })
}

fn command_tree_d(command: &str) -> Option<Command> {
    let full = GlobalKind::Full;
    Some(match command {
        "krew" => parent(
            "krew",
            vec![
                parent(
                    "index",
                    vec![
                        leaf::<KrewIndexListArgs>("list", command, full),
                        leaf::<KrewIndexAddArgs>("add", command, full),
                        leaf::<KrewIndexRemoveArgs>("remove", command, full),
                    ],
                ),
                leaf::<KrewUpdateArgs>("update", command, full),
                leaf::<KrewSearchArgs>("search", command, full),
                leaf::<KrewInfoArgs>("info", command, full),
                leaf::<KrewListArgs>("list", command, full),
                leaf::<KrewInstallArgs>("install", command, full),
                leaf::<KrewUninstallArgs>("uninstall", command, full),
                leaf::<KrewUpgradeArgs>("upgrade", command, full),
                leaf::<KrewVersionArgs>("version", command, full),
                leaf::<KrewHelpArgs>("help", command, full),
            ],
        ),
        // Unknown command: kubectl plugin forwarding. Globals
        // before the first positional are ours; everything from
        // the first positional on belongs to the plugin verbatim.
        _ => return None,
    })
}

/// pflag spellings clap cannot model, rewritten before parsing.
/// Only tokens before the `--` terminator are touched.
fn rewrite_args(command: &str, args: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            out.extend_from_slice(&args[i..]);
            break;
        }
        // exec: attached `-nVALUE` is the namespace global,
        // like every other kubectl command (#105).
        // conform/validate single-dash long flags, and `-output`.
        if let Some(rest) = arg.strip_prefix('-')
            && !rest.starts_with('-')
        {
            let (name, eq) = match rest.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (rest, None),
            };
            let single_dash_long = name == "output"
                || (matches!(command, "conform" | "validate")
                    && matches!(
                        name,
                        "live"
                            | "summary"
                            | "strict"
                            | "ignore-missing-schemas"
                            | "kubernetes-version"
                    ));
            if single_dash_long {
                out.push(match eq {
                    Some(v) => format!("--{name}={v}"),
                    None => format!("--{name}"),
                });
                i += 1;
                continue;
            }
        }
        // Optional-value flags, space form: only a recognized
        // value is consumed, anything else stays positional.
        let optional: Option<(&str, &[&str])> = match arg.as_str() {
            "--color" => Some(("--color", &["always", "never", "auto"])),
            "--dry-run" => Some(("--dry-run", &["client", "server", "none", "true", "false"])),
            "--cascade" if command == "delete" => {
                Some(("--cascade", &["background", "foreground", "orphan"]))
            }
            _ => None,
        };
        if let Some((flag, values)) = optional {
            match args.get(i + 1) {
                Some(v) if values.contains(&v.as_str()) => {
                    out.push(format!("{flag}={v}"));
                    i += 2;
                }
                _ if flag == "--cascade" => {
                    out.push("--cascade=background".into());
                    i += 1;
                }
                _ => {
                    out.push(arg.clone());
                    i += 1;
                }
            }
            continue;
        }
        out.push(arg.clone());
        i += 1;
    }
    // helm `-s FILE template ...`: -s before the template
    // subcommand is --show-only, not --server. Move leading -s
    // occurrences to just after `template`, spelled --show-only.
    if command == "helm"
        && let Some(kept) = rewrite_args_helm_show_only(&out)
    {
        return Ok(kept);
    }
    Ok(out)
}

fn rewrite_args_helm_show_only(out: &[String]) -> Option<Vec<String>> {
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
        "--server",
        "--request-timeout",
        "--v",
        "-v",
        "--certificate-authority",
        "--client-certificate",
        "--client-key",
        "--as-uid",
        "--cache-dir",
        "--tls-server-name",
        "-f",
        "--filename",
        "--color",
        "--dry-run",
    ];
    let mut show_only: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    let mut idx = 0;
    let mut template_at = None;
    while idx < out.len() {
        let tok = &out[idx];
        if tok == "template" {
            template_at = Some(kept.len());
            kept.push(tok.clone());
            idx += 1;
            break;
        }
        if tok == "-s" {
            if let Some(v) = out.get(idx + 1) {
                show_only.push(format!("--show-only={v}"));
                idx += 2;
                continue;
            }
            break;
        }
        if let Some(v) = tok.strip_prefix("-s").filter(|v| !v.is_empty()) {
            show_only.push(format!("--show-only={}", v.trim_prefix('=')));
            idx += 1;
            continue;
        }
        if !tok.starts_with('-') || tok == "-" {
            break;
        }
        let flag = tok.split('=').next().unwrap_or("");
        kept.push(tok.clone());
        idx += 1;
        if VALUE_GLOBALS.contains(&flag) && !tok.contains('=') && idx < out.len() {
            kept.push(out[idx].clone());
            idx += 1;
        }
    }
    if let Some(pos) = template_at
        && !show_only.is_empty()
    {
        kept.splice(pos + 1..pos + 1, show_only);
        kept.extend_from_slice(&out[idx..]);
        return Some(kept);
    }
    None
}

fn context_string(err: &clap::Error, kind: ContextKind) -> Option<String> {
    err.context().find_map(|(k, v)| {
        if k == kind {
            match v {
                ContextValue::String(s) => Some(s.clone()),
                ContextValue::Strings(ss) => ss.first().cloned(),
                _ => None,
            }
        } else {
            None
        }
    })
}

/// Map a clap parse error to the established usage-error shape
/// (`error: unknown flag: --x for get`, exit 2 via the caller).
fn map_error(err: clap::Error, command: &str, args: &[String], tree: &Command) -> anyhow::Error {
    let invalid_arg = context_string(&err, ContextKind::InvalidArg);
    // A value flag followed by another flag: pflag reports the
    // value flag as needing a value.
    if let Some(bad) = &invalid_arg
        && let Some(pos) = args.iter().position(|a| a == bad)
        && pos > 0
        && is_value_flag(tree, &args[pos - 1])
    {
        return anyhow::anyhow!("error: flag {} needs a value", args[pos - 1]);
    }
    match err.kind() {
        ErrorKind::UnknownArgument => {
            let bad = invalid_arg.unwrap_or_default();
            if bad.starts_with("--") {
                let name = bad.split('=').next().unwrap_or(&bad);
                anyhow::anyhow!("error: unknown flag: {name} for {command}")
            } else if bad.starts_with('-') && bad.len() > 1 {
                anyhow::anyhow!("error: unknown shorthand flag: {bad} for {command}")
            } else {
                anyhow::anyhow!("error: unknown flag: {bad} for {command}")
            }
        }
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => {
            // Missing value: value is empty, arg is
            // `--namespace <namespace>`. Invalid bool: value is
            // the bad spelling, arg is `--watch[=<watch>]`.
            let value = context_string(&err, ContextKind::InvalidValue).unwrap_or_default();
            let arg = invalid_arg.unwrap_or_default();
            let flag = arg.split(['[', ' ']).next().unwrap_or("").to_string();
            let flag = if flag.starts_with('-') {
                flag
            } else {
                format!("--{}", flag.replace('_', "-"))
            };
            if value.is_empty() {
                // Prefer the spelling the user typed (`-n`, `-c`).
                let typed = args
                    .last()
                    .filter(|t| t.starts_with('-') && is_value_flag(tree, t))
                    .cloned()
                    .unwrap_or(flag);
                anyhow::anyhow!("error: flag {typed} needs a value")
            } else {
                anyhow::anyhow!("error: invalid boolean value \"{value}\" for {flag}")
            }
        }
        ErrorKind::NoEquals | ErrorKind::WrongNumberOfValues | ErrorKind::TooFewValues => {
            let arg = invalid_arg.unwrap_or_default();
            let flag = arg.split_whitespace().next().unwrap_or("").to_string();
            if flag.starts_with('-') {
                anyhow::anyhow!("error: flag {flag} needs a value")
            } else {
                let first = err.to_string();
                anyhow::anyhow!(
                    "{}",
                    first.lines().next().unwrap_or("error: invalid argument")
                )
            }
        }
        _ => {
            let first = err.to_string();
            anyhow::anyhow!(
                "{}",
                first.lines().next().unwrap_or("error: invalid argument")
            )
        }
    }
}

/// Is `token` a known value-taking flag spelling in the tree?
fn is_value_flag(tree: &Command, token: &str) -> bool {
    fn walk(cmd: &Command, token: &str) -> bool {
        for arg in cmd.get_arguments() {
            if matches!(arg.get_action(), ArgAction::SetTrue) {
                continue;
            }
            let is_bool = arg
                .get_num_args()
                .is_some_and(|r| r.min_values() == 0 && r.max_values() == 1)
                && arg.is_require_equals_set();
            if is_bool {
                continue;
            }
            if let Some(long) = arg.get_long()
                && token == format!("--{long}")
            {
                return true;
            }
            if let Some(short) = arg.get_short()
                && token == format!("-{short}")
            {
                return true;
            }
            for alias in arg.get_aliases().unwrap_or_default() {
                if token == format!("--{alias}") {
                    return true;
                }
            }
        }
        cmd.get_subcommands().any(|sub| walk(sub, token))
    }
    walk(tree, token)
}

/// Matches chain from the top command down to the leaf, with the
/// subcommand path. An external subcommand (helm plugin, unknown
/// subcommand word) ends the chain with its verbatim args.
struct Parsed {
    chain: Vec<ArgMatches>,
    path: Vec<String>,
    external: Option<Vec<String>>,
}

fn parse_tree(tree: Command, command: &str, args: &[String]) -> Result<Parsed> {
    let argv: Vec<String> = std::iter::once(command.to_string())
        .chain(args.iter().cloned())
        .collect();
    let matches = tree
        .clone()
        .try_get_matches_from(&argv)
        .map_err(|e| map_error(e, command, args, &tree))?;
    // Walk the subcommand chain, remembering which names are
    // defined subcommands at each level.
    let mut chain = vec![matches];
    let mut path = Vec::new();
    let mut level = tree;
    let mut external = None;
    while let Some((name, sub)) = chain.last().unwrap().subcommand() {
        let name = name.to_string();
        let sub = sub.clone();
        let defined: Option<Command> = level
            .get_subcommands()
            .find(|c| c.get_name() == name || c.get_aliases().any(|a| a == name))
            .cloned();
        path.push(name);
        match defined {
            Some(cmd) => {
                // Canonical name (ls -> list, dependencies -> dependency).
                *path.last_mut().unwrap() = cmd.get_name().to_string();
                level = cmd;
                chain.push(sub);
            }
            None => {
                external = Some(
                    sub.get_many::<std::ffi::OsString>("")
                        .map(|v| v.map(|s| s.to_string_lossy().to_string()).collect())
                        .unwrap_or_default(),
                );
                break;
            }
        }
    }
    Ok(Parsed {
        chain,
        path,
        external,
    })
}

/// Last value of a single-value global across the chain
/// (leaf level wins over parent levels).
fn global_string(chain: &[ArgMatches], id: &str) -> Option<String> {
    chain
        .iter()
        .rev()
        .find_map(|m| m.get_one::<String>(id).cloned())
}

fn global_bool(chain: &[ArgMatches], id: &str) -> bool {
    // try_get_one: not every level defines every global
    // (`debug` exists only on helm levels, #105).
    chain
        .iter()
        .rev()
        .find_map(|m| m.try_get_one::<bool>(id).ok().flatten().copied())
        .unwrap_or(false)
}

fn global_present(chain: &[ArgMatches], id: &str) -> bool {
    chain.iter().any(|m| {
        m.contains_id(id) && m.value_source(id) == Some(clap::parser::ValueSource::CommandLine)
    })
}

fn global_append(chain: &[ArgMatches], id: &str) -> Vec<String> {
    let mut out = Vec::new();
    for m in chain {
        if let Some(values) = m.get_many::<String>(id) {
            out.extend(values.cloned());
        }
    }
    out
}

/// Reconstruct `rest` for a leaf command: subcommand path, then
/// local-flag and positional occurrences in argv order (clap
/// occurrence indices), local flags normalized to `--long[=v]`.
fn leaf_rest(tree_leaf: &Command, matches: &ArgMatches, path: &[String]) -> Vec<String> {
    let mut occurrences: Vec<(usize, String)> = Vec::new();
    for arg in tree_leaf.get_arguments() {
        let id = arg.get_id().as_str();
        if GLOBAL_IDS.contains(&id) || id == "after_dashdash" {
            continue;
        }
        let Some(indices) = matches.indices_of(id) else {
            continue;
        };
        let indices: Vec<usize> = indices.collect();
        if id == "args" {
            if let Some(values) = matches.get_many::<String>(id) {
                for (idx, value) in indices.iter().zip(values) {
                    occurrences.push((*idx, value.clone()));
                }
            }
            continue;
        }
        let long = arg.get_long().unwrap_or(id);
        let is_bool = arg.is_require_equals_set()
            && arg
                .get_num_args()
                .is_some_and(|r| r.min_values() == 0 && r.max_values() == 1);
        if is_bool {
            let values = matches.get_many::<bool>(id).into_iter().flatten();
            for (idx, value) in indices.iter().zip(values) {
                occurrences.push((
                    *idx,
                    if *value {
                        format!("--{long}")
                    } else {
                        format!("--{long}=false")
                    },
                ));
            }
        } else if let Some(values) = matches.get_many::<String>(id) {
            for (idx, value) in indices.iter().zip(values) {
                occurrences.push((*idx, format!("--{long}={value}")));
            }
        }
    }
    occurrences.sort_by_key(|(idx, _)| *idx);
    let mut rest: Vec<String> = path.to_vec();
    rest.extend(occurrences.into_iter().map(|(_, tok)| tok));
    rest
}

/// The leaf `Command` definition for a resolved path, for
/// rest reconstruction.
fn leaf_command(tree: &Command, path: &[String]) -> Option<Command> {
    let mut level = tree.clone();
    for name in path {
        let subs: Vec<Command> = level.get_subcommands().cloned().collect();
        level = subs.into_iter().find(|c| c.get_name() == name)?;
    }
    Some(level)
}

/// Subcommand-name validation with the established messages.
/// Runs after inapplicable-global validation, matching the old
/// order. Helm plugins and unknown kubectl commands skip it.
fn validate_subcommand(command: &str, path: &[String], rest: &[String]) -> Result<()> {
    let sub = path.first().map(|s| s.as_str()).unwrap_or("");
    let sub2 = path.get(1).map(|s| s.as_str()).unwrap_or("");
    match command {
        "auth" => {
            if !matches!(sub, "can-i" | "whoami" | "reconcile") {
                bail!("error: unknown auth subcommand \"{sub}\" (can-i|whoami|reconcile)");
            }
        }
        "certificate" => {
            if !matches!(sub, "approve" | "deny") {
                bail!("error: unknown certificate subcommand \"{sub}\" (approve|deny)");
            }
        }
        "rollout" => {
            if !matches!(
                sub,
                "status" | "history" | "restart" | "pause" | "resume" | "undo"
            ) {
                bail!("error: unknown rollout subcommand \"{sub}\"");
            }
        }
        "set" => {
            if !matches!(
                sub,
                "image" | "env" | "resources" | "selector" | "subject" | "serviceaccount" | "sa"
            ) {
                bail!(
                    "error: unknown set subcommand \"{sub}\" (image|env|resources|selector|subject|serviceaccount)"
                );
            }
        }
        "config" => {
            if !matches!(
                sub,
                "view"
                    | "current-context"
                    | "get-contexts"
                    | "use-context"
                    | "set-context"
                    | "delete-context"
                    | "rename-context"
                    | "set-cluster"
                    | "set-credentials"
                    | "unset"
                    | "get-clusters"
                    | "get-users"
                    | "set"
                    | "delete-cluster"
                    | "delete-user"
            ) {
                bail!("error: unknown config subcommand \"{sub}\"");
            }
        }
        "kubecm" => {
            if sub != "merge" {
                bail!("error: unknown kubecm subcommand \"{sub}\" (merge)");
            }
        }
        "helm" => match sub {
            "" => bail!(
                "error: unknown helm subcommand \"\" (template, lint, show, install, upgrade, uninstall, list, history, status, get, rollback, repo, search, package, pull, create, env, dependency, test, registry, plugin, verify, completion, help)"
            ),
            "repo" => {
                if !matches!(sub2, "add" | "list" | "update" | "remove" | "index") {
                    bail!("error: unknown helm repo subcommand \"{sub2}\"");
                }
            }
            "search" => {
                if !matches!(sub2, "repo" | "hub") {
                    bail!("error: unknown helm search subcommand \"{sub2}\" (repo|hub)");
                }
            }
            "get" => {
                let what = rest.get(1).map(|s| s.as_str()).unwrap_or("");
                if !matches!(
                    what,
                    "manifest" | "values" | "notes" | "hooks" | "metadata" | "all"
                ) {
                    bail!("error: unknown helm get subcommand \"{what}\"");
                }
            }
            "dependency" => {
                if !matches!(sub2, "list" | "update" | "build") {
                    bail!("error: unknown helm dependency subcommand \"{sub2}\"");
                }
            }
            "registry" => {
                if !matches!(sub2, "login" | "logout") {
                    bail!("error: unknown helm registry subcommand \"{sub2}\" (login|logout)");
                }
            }
            "plugin" if !matches!(sub2, "install" | "list" | "uninstall" | "update") => {
                bail!(
                    "error: unknown helm plugin subcommand \"{sub2}\" (list|install|uninstall|update)"
                );
            }
            _ => {}
        },
        "krew" => match sub {
            "index" => {
                if !matches!(sub2, "list" | "add" | "remove") {
                    bail!("error: unknown krew index subcommand \"{sub2}\" (list|add|remove)");
                }
            }
            "update" | "search" | "info" | "list" | "install" | "uninstall" | "upgrade"
            | "version" | "help" => {}
            other => bail!(
                "error: unknown krew subcommand \"{other}\" (index, update, search, info, list, install, uninstall, upgrade, version)"
            ),
        },
        _ => {}
    }
    Ok(())
}

pub(crate) fn parse(command: &str, args: &[String]) -> Result<GlobalOpts> {
    let known = KNOWN_COMMANDS.contains(&command);
    let rewritten = rewrite_args(command, args)?;
    let tree = command_tree(command);
    let parsed = parse_tree(tree.clone(), command, &rewritten)?;
    let chain = &parsed.chain;
    let leaf_matches = chain.last().unwrap();

    let mut opts = GlobalOpts {
        namespace: global_string(chain, "namespace"),
        all_namespaces: global_bool(chain, "all_namespaces"),
        output: global_string(chain, "output"),
        selector: global_string(chain, "selector"),
        field_selector: global_string(chain, "field_selector"),
        sort_by: global_string(chain, "sort_by"),
        show_labels: global_bool(chain, "show_labels"),
        no_headers: global_bool(chain, "no_headers"),
        ..Default::default()
    };
    parse_globals(
        &mut opts,
        chain,
        command,
        &tree,
        &parsed,
        leaf_matches,
        known,
    )?;

    let helm_plugin = command == "helm"
        && parsed.external.is_some()
        && parsed.path.first().is_some_and(|first| {
            !crate::helm::cli::HELM_BUILTIN_SUBCOMMANDS.contains(&first.as_str())
        });
    if let Some(external) = &parsed.external {
        opts.rest = parsed.path.clone();
        opts.rest.extend(external.iter().cloned());
    } else if !known {
        // Unknown kubectl command: trailing verbatim args, with
        // `--` split out like every other command.
        let mut rest: Vec<String> = leaf_matches
            .get_many::<String>("args")
            .map(|v| v.cloned().collect())
            .unwrap_or_default();
        if let Some(pos) = rest.iter().position(|a| a == "--") {
            opts.after_dashdash = rest.split_off(pos + 1);
            rest.pop();
        }
        opts.rest = rest;
    } else if let Some(leaf_cmd) = leaf_command(&tree, &parsed.path) {
        // A parent with no subcommand chosen has no positional
        // args of its own; rest is just the path and subcommand
        // validation below reports the missing word.
        let is_leaf = leaf_cmd.get_subcommands().next().is_none();
        opts.rest = if is_leaf {
            leaf_rest(&leaf_cmd, leaf_matches, &parsed.path)
        } else {
            parsed.path.clone()
        };
        if is_leaf {
            opts.after_dashdash = leaf_matches
                .get_many::<String>("after_dashdash")
                .map(|v| v.cloned().collect())
                .unwrap_or_default();
        }
        // `--` only separates a command for exec/run/debug (and
        // `create deployment|job|cronjob`, whose container command
        // it is, #121); everywhere else the tokens after it are
        // ordinary positionals (`helm verify -- -chart.tgz`,
        // #105). Fold them back into rest behind the `--`
        // marker so positionals() sees them verbatim while flag
        // scanners stop at the marker.
        let dashdash_is_command = matches!(command, "exec" | "run" | "debug")
            || (command == "create"
                && matches!(
                    positionals(&opts.rest).first().map(|s| s.as_str()),
                    Some("deployment" | "deploy" | "job" | "cronjob" | "cj")
                ));
        if !dashdash_is_command && !opts.after_dashdash.is_empty() {
            opts.rest.push("--".into());
            opts.rest.append(&mut opts.after_dashdash);
        }
    }

    parse_validate_empty(&opts, &rewritten, known, helm_plugin, command, &parsed)?;
    validate_args(command, &opts)?;
    opts.typed = super::typed::TypedCommand::from_command(command, &opts);
    Ok(opts)
}

fn parse_globals(
    opts: &mut GlobalOpts,
    chain: &[ArgMatches],
    command: &str,
    tree: &Command,
    parsed: &Parsed,
    leaf_matches: &ArgMatches,
    _known: bool,
) -> Result<()> {
    // --watch / --watch-only: last occurrence wins for `watch`.
    {
        let mut events: Vec<(usize, usize, bool, bool)> = Vec::new();
        for (level, m) in chain.iter().enumerate() {
            for (id, only) in [("watch", false), ("watch_only", true)] {
                if let (Some(values), Some(indices)) = (m.get_many::<bool>(id), m.indices_of(id)) {
                    for (idx, value) in indices.zip(values) {
                        events.push((level, idx, only, *value));
                    }
                }
            }
        }
        events.sort_by_key(|(level, idx, _, _)| (*level, *idx));
        for (_, _, only, value) in events {
            opts.watch = value;
            opts.watch_set = true;
            if only {
                opts.watch_only = value;
            }
        }
    }
    opts.color = match global_string(chain, "color").as_deref() {
        None => false,
        Some("always" | "true" | "yes" | "1") => true,
        Some("never" | "false" | "no" | "0") => false,
        Some("auto") => std::io::IsTerminal::is_terminal(&std::io::stdout()),
        Some(other) => bail!("error: invalid --color value \"{other}\" (always|never|auto)"),
    };
    opts.show_managed_fields = global_bool(chain, "show_managed_fields");
    opts.ignore_not_found = global_bool(chain, "ignore_not_found");
    opts.filename = global_append(chain, "filename");
    opts.dry_run = match global_string(chain, "dry_run").as_deref() {
        None => None,
        Some("none" | "false") => None,
        Some(v @ ("client" | "server" | "true")) => Some(v.to_string()),
        Some(other) => {
            bail!("error: invalid --dry-run value \"{other}\" (client|server|none)")
        }
    };
    opts.context = global_string(chain, "context");
    opts.kubeconfig = global_string(chain, "kubeconfig");
    opts.cluster = global_string(chain, "cluster");
    opts.user = global_string(chain, "user");
    opts.impersonate = global_string(chain, "impersonate");
    opts.impersonate_groups = global_append(chain, "impersonate_groups");
    opts.token = global_string(chain, "token");
    opts.token_file = global_string(chain, "token_file");
    opts.insecure = global_bool(chain, "insecure");
    opts.insecure_set = global_present(chain, "insecure");
    opts.server = global_string(chain, "server");
    opts.debug = global_bool(chain, "debug");
    opts.request_timeout = global_string(chain, "request_timeout");
    opts.verbosity = global_string(chain, "verbosity");
    opts.certificate_authority = global_string(chain, "certificate_authority");
    opts.client_certificate = global_string(chain, "client_certificate");
    opts.client_key = global_string(chain, "client_key");
    opts.impersonate_uid = global_string(chain, "impersonate_uid");
    opts.cache_dir = global_string(chain, "cache_dir");
    opts.tls_server_name = global_string(chain, "tls_server_name");

    // Helm values files in CLI order: -f occurrences before the
    // subcommand, then -f/--values interleaved at the leaf.
    if command == "helm" {
        let mut ordered: Vec<String> = Vec::new();
        for m in &chain[..chain.len() - 1] {
            if let Some(values) = m.get_many::<String>("filename") {
                ordered.extend(values.cloned());
            }
        }
        let mut leaf_events: Vec<(usize, String)> = Vec::new();
        let leaf_has_values = leaf_command(tree, &parsed.path)
            .is_some_and(|c| c.get_arguments().any(|a| a.get_id() == "values"));
        for id in ["filename", "values"] {
            if id == "values" && !leaf_has_values {
                continue;
            }
            if let (Some(values), Some(indices)) = (
                leaf_matches.get_many::<String>(id),
                leaf_matches.indices_of(id),
            ) {
                for (idx, value) in indices.zip(values) {
                    leaf_events.push((idx, value.clone()));
                }
            }
        }
        leaf_events.sort_by_key(|(idx, _)| *idx);
        ordered.extend(leaf_events.into_iter().map(|(_, v)| v));
        opts.ordered_values = ordered;
    }
    Ok(())
}

fn parse_validate_empty(
    opts: &GlobalOpts,
    rewritten: &[String],
    known: bool,
    helm_plugin: bool,
    command: &str,
    parsed: &Parsed,
) -> Result<()> {
    // Inline empty values (`--flag=`, `-f=`) are usage errors;
    // space-form empty identity values likewise (an empty context
    // or token silently falling back is a wrong-cluster hazard).
    for tok in rewritten.iter().take_while(|a| a.as_str() != "--") {
        if let Some((flag, value)) = tok.split_once('=')
            && flag.starts_with('-')
            && value.is_empty()
            && !matches!(flag, "--color" | "--dry-run" | "--cascade")
        {
            bail!("error: flag {flag} needs a value");
        }
    }
    for (flag, value) in [
        ("-n/--namespace", &opts.namespace),
        ("-o/--output", &opts.output),
        ("--sort-by", &opts.sort_by),
        ("--context", &opts.context),
        ("--kubeconfig", &opts.kubeconfig),
        ("--cluster", &opts.cluster),
        ("--user", &opts.user),
        ("--as", &opts.impersonate),
        ("--token", &opts.token),
        ("--token-file", &opts.token_file),
        ("--server", &opts.server),
        ("--request-timeout", &opts.request_timeout),
        ("-v/--v", &opts.verbosity),
        ("--certificate-authority", &opts.certificate_authority),
        ("--client-certificate", &opts.client_certificate),
        ("--client-key", &opts.client_key),
        ("--as-uid", &opts.impersonate_uid),
        ("--cache-dir", &opts.cache_dir),
        ("--tls-server-name", &opts.tls_server_name),
    ] {
        if value.as_deref() == Some("") {
            bail!("error: flag {flag} needs a value");
        }
    }
    if opts.impersonate_groups.iter().any(|g| g.is_empty())
        || opts.filename.iter().any(|f| f.is_empty())
    {
        bail!("error: flag needs a value");
    }

    if known && !helm_plugin {
        validate_globals(command, opts)?;
        validate_subcommand(command, &parsed.path, &opts.rest)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(cmd: &str, args: &[&str]) -> Result<GlobalOpts> {
        super::parse(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn globals_anywhere_combined_and_equals() {
        let o = parse("get", &["-n", "prod", "pods", "-Aw", "-ojson"]).unwrap();
        assert_eq!(o.namespace.as_deref(), Some("prod"));
        assert!(o.all_namespaces && o.watch);
        assert_eq!(o.output.as_deref(), Some("json"));
        assert_eq!(o.rest, ["pods"]);
        // Globals before and after a subcommand word.
        let o = parse("auth", &["-n", "prod", "can-i", "get", "pods"]).unwrap();
        assert_eq!(o.namespace.as_deref(), Some("prod"));
        assert_eq!(o.rest, ["can-i", "get", "pods"]);
        let o = parse("helm", &["-n", "prod", "list", "-q"]).unwrap();
        assert_eq!(o.namespace.as_deref(), Some("prod"));
        assert_eq!(o.rest, ["list", "--short"]);
        // Last occurrence wins, bool =false forms included.
        let o = parse(
            "logs",
            &["pod", "--all-containers", "--all-containers=false", "-f"],
        )
        .unwrap();
        assert!(o.rest.contains(&"--all-containers=false".to_string()));
        assert!(o.rest.contains(&"--follow".to_string()));
    }

    #[test]
    fn errors_keep_established_shape() {
        for (cmd, args, want) in [
            (
                "get",
                &["pods", "--bogus"][..],
                "unknown flag: --bogus for get",
            ),
            (
                "get",
                &["pods", "-Z"][..],
                "unknown shorthand flag: -Z for get",
            ),
            (
                "get",
                &["pods", "--namespace"][..],
                "flag --namespace needs a value",
            ),
            ("get", &["pods", "-n"][..], "flag -n needs a value"),
            (
                "get",
                &["pods", "--namespace", "--watch"][..],
                "flag --namespace needs a value",
            ),
            (
                "get",
                &["pods", "--watch=banana"][..],
                "invalid boolean value \"banana\" for --watch",
            ),
            (
                "ctx",
                &["-n", "prod"][..],
                "flag -n/--namespace is not supported for ctx",
            ),
            (
                "get",
                &["--dry-run", "pods"][..],
                "unknown flag: --dry-run for get",
            ),
            ("auth", &["bogus"][..], "unknown auth subcommand \"bogus\""),
            ("krew", &["bogus"][..], "unknown krew subcommand \"bogus\""),
            (
                "helm",
                &["repo", "bogus"][..],
                "unknown helm repo subcommand \"bogus\"",
            ),
            (
                "logs",
                &["deploy/web", "--filename", "/nonexistent"][..],
                "unknown flag: --filename for logs",
            ),
            (
                "logs",
                &["deploy/web", "-w"][..],
                "unknown flag: --watch for logs",
            ),
            (
                "exec",
                &["pod", "--filename", "/nonexistent", "--", "ls"][..],
                "unknown flag: --filename for exec",
            ),
        ] {
            let err = parse(cmd, args).unwrap_err().to_string();
            assert!(err.contains(want), "{cmd} {args:?}: {err}");
        }
    }

    #[test]
    fn dashdash_plugin_and_helm_plugin_verbatim() {
        let o = parse("exec", &["pod", "-it", "--", "ls", "-la"]).unwrap();
        assert_eq!(o.after_dashdash, ["ls", "-la"]);
        assert_eq!(o.rest, ["pod", "--stdin", "--tty"]);
        // Unknown kubectl command: plugin args verbatim.
        let o = parse("someplugin", &["--whatever", "x", "--", "y"]).unwrap();
        assert_eq!(o.rest, ["--whatever", "x"]);
        assert_eq!(o.after_dashdash, ["y"]);
        // Helm plugin: globals before it are helm's, rest verbatim.
        let o = parse("helm", &["-n", "prod", "myplugin", "--flag", "-n", "other"]).unwrap();
        assert_eq!(o.namespace.as_deref(), Some("prod"));
        assert_eq!(o.rest, ["myplugin", "--flag", "-n", "other"]);
    }

    #[test]
    fn dashdash_positionals_and_cli_parity_105() {
        // #105: helm args after `--` are positionals, even
        // hyphen-leading ones.
        for (args, want) in [
            (
                &["verify", "--", "-chart.tgz"][..],
                vec!["verify", "-chart.tgz"],
            ),
            (
                &["lint", "--", "-chart.tgz"][..],
                vec!["lint", "-chart.tgz"],
            ),
            (
                &["plugin", "install", "--", "-plug"][..],
                vec!["plugin", "install", "-plug"],
            ),
            (
                &["template", "rel", "--", "-chart.tgz"][..],
                vec!["template", "rel", "-chart.tgz"],
            ),
        ] {
            let o = parse("helm", args).unwrap();
            assert_eq!(positionals(&o.rest), want, "{args:?}");
            assert!(o.after_dashdash.is_empty());
        }
        // A flag-shaped token after `--` is not a flag.
        let o = parse("helm", &["template", "rel", "./c", "--", "--set=x"]).unwrap();
        assert!(!o.has("--set"));
        assert_eq!(positionals(&o.rest), ["template", "rel", "./c", "--set=x"]);
        // exec attached namespace, both positions (the leading
        // form is reordered after `exec` by cli_shared).
        let o = parse("exec", &["-nprod", "pod", "--", "echo", "ok"]).unwrap();
        assert_eq!(o.namespace.as_deref(), Some("prod"));
        assert_eq!(o.after_dashdash, ["echo", "ok"]);
        // set resources -c/--containers.
        let o = parse(
            "set",
            &["resources", "deploy/web", "-c", "busy", "--limits=cpu=200m"],
        )
        .unwrap();
        let super::typed::TypedCommand::Set(set) = &o.typed else {
            panic!("typed set");
        };
        assert_eq!(set.containers(), Some("busy"));
        assert_eq!(set.limits(), Some("cpu=200m"));
        // helm --debug before/after the subcommand.
        for args in [
            &["--debug", "template", "rel", "./c"][..],
            &["template", "--debug", "rel", "./c"][..],
            &["repo", "--debug", "list"][..],
        ] {
            let o = parse("helm", args).unwrap();
            assert!(o.debug, "{args:?}");
        }
        // kubectl has no --debug.
        assert!(parse("get", &["pods", "--debug"]).is_err());
    }

    #[test]
    fn optional_value_and_single_dash_forms() {
        let o = parse("delete", &["pod", "x", "--cascade"]).unwrap();
        assert!(o.rest.contains(&"--cascade=background".to_string()));
        let o = parse("delete", &["pod", "x", "--cascade", "orphan"]).unwrap();
        assert!(o.rest.contains(&"--cascade=orphan".to_string()));
        let o = parse("apply", &["-f", "x.yaml", "--dry-run", "server"]).unwrap();
        assert_eq!(o.dry_run.as_deref(), Some("server"));
        let o = parse("get", &["pods", "--color", "always"]).unwrap();
        assert!(o.color);
        // --color does not swallow a positional.
        let o = parse("get", &["--color", "pods"]).unwrap();
        assert!(o.color);
        assert_eq!(o.rest, ["pods"]);
        let o = parse("conform", &["-summary", "-output", "json", "x.yaml"]).unwrap();
        assert_eq!(o.output.as_deref(), Some("json"));
        assert!(o.rest.contains(&"--summary".to_string()));
    }

    #[test]
    fn helm_values_order_and_ctx_delete() {
        let o = parse(
            "helm",
            &[
                "template",
                "rel",
                "./chart",
                "--values",
                "v1.yaml",
                "-f",
                "f1.yaml",
                "--values=v2.yaml",
            ],
        )
        .unwrap();
        assert_eq!(o.ordered_values, ["v1.yaml", "f1.yaml", "v2.yaml"]);
        let o = parse("ctx", &["old1", "-d", "old2", "old3"]).unwrap();
        assert_eq!(o.rest, ["old1", "--delete", "old2", "old3"]);
        // Create source order is preserved in rest.
        let o = parse(
            "create",
            &[
                "configmap",
                "cm",
                "--from-literal=a=1",
                "--from-file=b.txt",
                "--from-literal=c=2",
            ],
        )
        .unwrap();
        assert_eq!(
            o.rest,
            [
                "configmap",
                "cm",
                "--from-literal=a=1",
                "--from-file=b.txt",
                "--from-literal=c=2"
            ]
        );
    }
    #[test]
    fn connection_globals_126() {
        // #126: all 8 standard kubectl connection globals
        // populate GlobalOpts (and the typed common args).
        let o = parse(
            "get",
            &[
                "pods",
                "--request-timeout=10s",
                "-v",
                "6",
                "--certificate-authority",
                "ca.crt",
                "--client-certificate=cert.pem",
                "--client-key",
                "key.pem",
                "--as",
                "alice",
                "--as-uid=1234",
                "--cache-dir",
                "/tmp/cache",
                "--tls-server-name=localhost",
            ],
        )
        .unwrap();
        assert_eq!(o.request_timeout.as_deref(), Some("10s"));
        assert_eq!(o.verbosity.as_deref(), Some("6"));
        assert_eq!(o.certificate_authority.as_deref(), Some("ca.crt"));
        assert_eq!(o.client_certificate.as_deref(), Some("cert.pem"));
        assert_eq!(o.client_key.as_deref(), Some("key.pem"));
        assert_eq!(o.impersonate_uid.as_deref(), Some("1234"));
        assert_eq!(o.cache_dir.as_deref(), Some("/tmp/cache"));
        assert_eq!(o.tls_server_name.as_deref(), Some("localhost"));
        assert_eq!(o.rest, ["pods"]);
        let super::typed::TypedCommand::Get(g) = &o.typed else {
            panic!("typed get");
        };
        assert_eq!(g.common.request_timeout.as_deref(), Some("10s"));
        assert_eq!(g.common.verbosity.as_deref(), Some("6"));
        assert_eq!(g.common.impersonate_uid.as_deref(), Some("1234"));
        // Invalid values are usage errors, not silent no-ops.
        for args in [
            &["pods", "--request-timeout=abc"][..],
            &["pods", "--request-timeout=inf"][..],
            &["pods", "--request-timeout=-5s"][..],
            &["pods", "--request-timeout="][..],
            &["pods", "--v=abc"][..],
            &["pods", "--v=-1"][..],
            &["pods", "--v="][..],
            &["pods", "--cache-dir="][..],
        ] {
            assert!(parse("get", args).is_err(), "{args:?}");
        }
        // Surfaces that do not honor connection globals reject
        // them like --token/--server.
        assert!(parse("krew", &["list", "--request-timeout=10s"]).is_err());
        assert!(parse("ctx", &["--cache-dir=/tmp/cache"]).is_err());
        // Helm/stern/tool surfaces honor them like --as/--token.
        assert!(parse("helm", &["list", "--request-timeout=10s"]).is_ok());
        assert!(parse("stern", &["app", "-v", "0"]).is_ok());
    }

    #[test]
    fn config_set_cluster_credentials_globals_126() {
        // #126: --certificate-authority/--tls-server-name are
        // globals now; config set-cluster must still write them
        // into the cluster entry (likewise client cert/key for
        // set-credentials).
        let dir =
            std::env::temp_dir().join(format!("kube-oxide-config-126-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let save = dir.join("config");
        let save = save.to_string_lossy().to_string();
        let o = parse(
            "config",
            &[
                "set-cluster",
                "test",
                "--server=https://localhost:6443",
                "--certificate-authority",
                "ca.crt",
                "--tls-server-name",
                "sni",
            ],
        )
        .unwrap();
        let mut config = serde_json::json!({"clusters": [], "contexts": [], "users": []});
        config_cmd_set_cluster(&o, &mut config, &save, &save).unwrap();
        let cluster = &config["clusters"][0]["cluster"];
        assert_eq!(cluster["server"], "https://localhost:6443");
        assert_eq!(cluster["certificate-authority"], "ca.crt");
        assert_eq!(cluster["tls-server-name"], "sni");

        let o = parse(
            "config",
            &[
                "set-credentials",
                "alice",
                "--client-certificate=cert.pem",
                "--client-key",
                "key.pem",
            ],
        )
        .unwrap();
        config_cmd_set_credentials(&o, &mut config, &save, &save).unwrap();
        let user = &config["users"][0]["user"];
        assert_eq!(user["client-certificate"], "cert.pem");
        assert_eq!(user["client-key"], "key.pem");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
