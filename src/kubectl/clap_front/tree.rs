use super::*;

/// Global arg ids, shared by every command. Local args generated
/// from typed structs are filtered against these (the structs
/// flatten a common-args struct with the same ids).
pub(super) const GLOBAL_IDS: &[&str] = &[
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

pub(super) fn parse_bool_value(s: &str) -> Result<bool, String> {
    parse_bool("--flag", Some(s)).map_err(|_| format!("invalid boolean value \"{s}\""))
}

/// pflag bool flag: `--flag`, `--flag=true`, `--flag=false`
/// (space form does not consume the next token).
pub(super) fn bool_arg(arg: Arg) -> Arg {
    let id = arg.get_id().clone();
    arg.action(ArgAction::Set)
        .overrides_with(id)
        .num_args(0..=1)
        .require_equals(true)
        .default_missing_value("true")
        .value_parser(clap::builder::ValueParser::new(parse_bool_value))
}

pub(super) fn value_arg(arg: Arg) -> Arg {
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
pub(super) enum GlobalKind {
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

pub(super) fn global_args(kind: GlobalKind) -> Vec<Arg> {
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
pub(super) fn local_args<T: CommandFactory>(command: &str, leaf_name: &str) -> Vec<Arg> {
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

pub(super) fn base_command(name: &'static str) -> Command {
    Command::new(name)
        .disable_help_flag(true)
        .disable_version_flag(true)
        .disable_help_subcommand(true)
        .allow_negative_numbers(true)
        .infer_long_args(false)
}

pub(super) fn leaf<T: CommandFactory>(
    name: &'static str,
    command: &str,
    kind: GlobalKind,
) -> Command {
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

pub(super) fn parent(name: &'static str, subs: Vec<Command>) -> Command {
    parent_kind(name, subs, GlobalKind::Full)
}

pub(super) fn parent_kind(name: &'static str, subs: Vec<Command>, kind: GlobalKind) -> Command {
    base_command(name)
        .args(global_args(kind))
        .subcommands(subs)
        .allow_external_subcommands(true)
}

pub(super) fn command_tree(command: &str) -> Command {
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

pub(super) fn command_tree_a(command: &str) -> Option<Command> {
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

pub(super) fn command_tree_b(command: &str) -> Option<Command> {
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
        "kuberc" => parent(
            "kuberc",
            vec![
                leaf::<KubercViewArgs>("view", command, full),
                leaf::<KubercSetArgs>("set", command, full),
            ],
        ),
        "kubecm" => parent(
            "kubecm",
            vec![leaf::<KubecmMergeArgs>("merge", command, full)],
        ),
        _ => return None,
    })
}

pub(super) fn command_tree_c(command: &str) -> Option<Command> {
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
                leaf::<HelmPushArgs>("push", command, full),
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

pub(super) fn command_tree_d(command: &str) -> Option<Command> {
    let full = GlobalKind::Full;
    Some(match command {
        "krew" => parent(
            "krew",
            vec![
                parent(
                    "index",
                    vec![
                        leaf::<KrewIndexListArgs>("list", command, full).alias("ls"),
                        leaf::<KrewIndexAddArgs>("add", command, full),
                        leaf::<KrewIndexRemoveArgs>("remove", command, full).alias("rm"),
                    ],
                ),
                leaf::<KrewUpdateArgs>("update", command, full),
                leaf::<KrewSearchArgs>("search", command, full),
                leaf::<KrewInfoArgs>("info", command, full),
                leaf::<KrewListArgs>("list", command, full).alias("ls"),
                leaf::<KrewInstallArgs>("install", command, full),
                leaf::<KrewUninstallArgs>("uninstall", command, full)
                    .alias("rm")
                    .alias("remove"),
                leaf::<KrewUpgradeArgs>("upgrade", command, full),
                leaf::<KrewOutdatedArgs>("outdated", command, full),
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
