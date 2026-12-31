use super::*;

/// Generate a clap Parser struct + `from_opts` conversion. Fields
/// are `name: Type = init` where init may use the bound opts ident.
macro_rules! typed_args {
    ($name:ident, $cmd:literal, $common:ty, |$o:ident| {
        $( $(#[$attr:meta])* $field:ident : $ty:ty = $init:expr ),* $(,)?
    }) => {
        // Fields mirror the per-command flag spec; a few accepted
        // flags are not acted on yet, and config/krew bodies still
        // read rest (see #84 report), hence dead_code allowance.
        #[allow(dead_code)]
        #[derive(Parser, Debug, Clone, Default)]
        #[command(name = $cmd, disable_help_flag = true)]
        pub struct $name {
            #[command(flatten)]
            pub common: $common,
            $( $(#[$attr])* pub $field: $ty, )*
        }
        #[allow(dead_code)]
        impl $name {
            pub fn from_opts($o: &GlobalOpts) -> Self {
                Self {
                    common: <$common>::from($o),
                    $( $field: $init, )*
                }
            }
        }
    };
}

// ---- kubectl read commands ----

typed_args!(GetArgs, "kubectl-oxide get", CommonArgs, |o| {
    /// TYPE [NAME...] positionals (empty for `get -f FILE`).
    resources: Vec<String> = pos(o),
    #[arg(long = "show-kind")]
    show_kind: bool = b(o, &["--show-kind"]),
    #[arg(long)]
    raw: Option<String> = v(o, &["--raw"]),
    #[arg(long = "chunk-size")]
    chunk_size: Option<String> = v(o, &["--chunk-size"]),
    #[arg(short = 'R', long)]
    recursive: bool = b(o, &["--recursive", "-R"]),
    #[arg(short, long)]
    kustomize: Option<String> = v(o, &["-k", "--kustomize"]),
});
typed_args!(DescribeArgs, "kubectl-oxide describe", CommonArgs, |o| {
    #[arg(short = 'R', long)]
    recursive: bool = b(o, &["--recursive", "-R"]),
    #[arg(short, long)]
    kustomize: Option<String> = v(o, &["-k", "--kustomize"]),
    args: Vec<String> = pos(o),
});
typed_args!(ApiResourcesArgs, "kubectl-oxide api-resources", CommonArgs, |o| {
    /// Discovery cache use; `--cached=false` disables it.
    #[arg(long)]
    cached: bool = ob(o, "--cached").unwrap_or(true),
    /// --namespaced[=true|false]: unset lists both scopes.
    #[arg(long)]
    namespaced: Option<bool> = ob(o, "--namespaced"),
    #[arg(long = "api-group")]
    api_group: Option<String> = v(o, &["--api-group"]),
    /// --verbs list,get (repeatable): all must be supported.
    #[arg(long)]
    verbs: Vec<String> = vs(o, "--verbs")
        .iter()
        .flat_map(|v| v.split(',').map(str::to_string).collect::<Vec<_>>())
        .collect(),
    /// --categories all,apps (repeatable): any must match.
    #[arg(long)]
    categories: Vec<String> = vs(o, "--categories")
        .iter()
        .flat_map(|v| v.split(',').map(str::to_string).collect::<Vec<_>>())
        .collect(),
    args: Vec<String> = pos(o),
});
typed_args!(ApiVersionsArgs, "kubectl-oxide api-versions", CommonArgs, |o| {
    args: Vec<String> = pos(o),
});
typed_args!(VersionArgs, "kubectl-oxide version", CommonArgs, |o| {
    #[arg(long)]
    client: bool = b(o, &["--client"]),
    args: Vec<String> = pos(o),
});
typed_args!(ClusterInfoArgs, "kubectl-oxide cluster-info", CommonArgs, |o| {
    args: Vec<String> = pos(o),
});
typed_args!(EventsArgs, "kubectl-oxide events", CommonArgs, |o| {
    #[arg(long = "for")]
    for_object: Option<String> = v(o, &["--for"]),
    #[arg(long)]
    types: Option<String> = v(o, &["--types"]),
    args: Vec<String> = pos(o),
});
typed_args!(TopArgs, "kubectl-oxide top", CommonArgs, |o| {
    /// pods|nodes (first positional, defaults to pods downstream).
    #[arg(skip)]
    what: Option<String> = o.rest.first().cloned(),
    #[arg(long)]
    containers: bool = b(o, &["--containers"]),
    args: Vec<String> = pos(o),
});
typed_args!(ExplainArgs, "kubectl-oxide explain", CommonArgs, |o| {
    #[arg(long)]
    recursive: bool = b(o, &["--recursive"]),
    #[arg(long = "api-version")]
    api_version: Option<String> = v(o, &["--api-version"]),
    args: Vec<String> = pos(o),
});
typed_args!(CompletionArgs, "kubectl-oxide completion", CommonArgs, |o| {
    #[arg(skip)]
    shell: Option<String> = o.rest.first().cloned(),
    args: Vec<String> = pos(o),
});
typed_args!(KustomizeArgs, "kubectl-oxide kustomize", CommonArgs, |o| {
    #[arg(skip)]
    dir: Option<String> = o.rest.first().cloned(),
    args: Vec<String> = pos(o),
});
typed_args!(PluginArgs, "kubectl-oxide plugin", CommonArgs, |o| {
    args: Vec<String> = pos(o),
});

// auth can-i|whoami
typed_args!(AuthCanIArgs, "kubectl-oxide auth can-i", CommonArgs, |o| {
    #[arg(long)]
    list: bool = b(o, &["--list"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(AuthWhoamiArgs, "kubectl-oxide auth whoami", CommonArgs, |o| {
    #[arg(long)]
    list: bool = b(o, &["--list"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(AuthReconcileArgs, "kubectl-oxide auth reconcile", CommonArgs, |o| {
    #[arg(long = "remove-extra-permissions")]
    remove_extra_permissions: bool = b(o, &["--remove-extra-permissions"]),
    #[arg(long = "remove-extra-subjects")]
    remove_extra_subjects: bool = b(o, &["--remove-extra-subjects"]),
    args: Vec<String> = pos_skip(o, 1),
});
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum AuthCommand {
    CanI(AuthCanIArgs),
    Whoami(AuthWhoamiArgs),
    Reconcile(AuthReconcileArgs),
}
impl AuthCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.first().map(|s| s.as_str()) {
            Some("whoami") => Self::Whoami(AuthWhoamiArgs::from_opts(o)),
            Some("reconcile") => Self::Reconcile(AuthReconcileArgs::from_opts(o)),
            _ => Self::CanI(AuthCanIArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::CanI(_) => "can-i",
            Self::Whoami(_) => "whoami",
            Self::Reconcile(_) => "reconcile",
        }
    }
}

/// One `create configmap/secret` data source, in CLI order.
#[derive(Debug, Clone)]
pub enum CreateSource {
    Literal(String),
    File(String),
    EnvFile(String),
}
pub(crate) fn create_sources(o: &GlobalOpts) -> Vec<CreateSource> {
    let mut out = Vec::new();
    // Generator scan starts after kind[/subtype] + name, matching
    // cmd_create_generator's original index arithmetic.
    let name_idx = if o.rest.first().map(|s| s.as_str()) == Some("secret")
        && matches!(
            o.rest.get(1).map(|s| s.as_str()),
            Some("generic" | "tls" | "docker-registry")
        ) {
        2
    } else {
        1
    };
    let mut i = name_idx + 1;
    while i < o.rest.len() {
        let arg = &o.rest[i];
        for (flag, make) in [
            (
                "--from-literal",
                CreateSource::Literal as fn(String) -> CreateSource,
            ),
            ("--from-file", CreateSource::File),
            ("--from-env-file", CreateSource::EnvFile),
        ] {
            if let Some(v) = arg.strip_prefix(&format!("{flag}=")) {
                out.push(make(v.to_string()));
            } else if arg == flag {
                i += 1;
                if let Some(v) = o.rest.get(i) {
                    out.push(make(v.clone()));
                }
            }
        }
        i += 1;
    }
    out
}

// ---- kubectl write commands ----

typed_args!(CreateArgs, "kubectl-oxide create", CommonArgs, |o| {
    /// Generator kind (namespace|configmap|secret|deployment|...),
    /// absent for `create -f FILE`.
    #[arg(skip)]
    kind: Option<String> = o.rest.first().cloned(),
    #[arg(long)]
    duration: Option<String> = v(o, &["--duration"]),
    #[arg(long = "from-literal")]
    from_literal: Vec<String> = vs(o, "--from-literal"),
    #[arg(long = "from-file")]
    from_file: Vec<String> = vs(o, "--from-file"),
    #[arg(long = "from-env-file")]
    from_env_file: Vec<String> = vs(o, "--from-env-file"),
    /// `--from-literal/--from-file/--from-env-file` in CLI order
    /// (later sources overwrite earlier keys in the generator).
    #[arg(skip)]
    sources: Vec<CreateSource> = create_sources(o),
    #[arg(long)]
    cert: Option<String> = v(o, &["--cert"]),
    #[arg(long)]
    key: Option<String> = v(o, &["--key"]),
    #[arg(long = "docker-server")]
    docker_server: Option<String> = v(o, &["--docker-server"]),
    #[arg(long = "docker-username")]
    docker_username: Option<String> = v(o, &["--docker-username"]),
    #[arg(long = "docker-password")]
    docker_password: Option<String> = v(o, &["--docker-password"]),
    #[arg(long = "docker-email")]
    docker_email: Option<String> = v(o, &["--docker-email"]),
    #[arg(long)]
    image: Option<String> = v(o, &["--image"]),
    #[arg(long)]
    replicas: Option<String> = v(o, &["--replicas"]),
    #[arg(long)]
    port: Option<String> = v(o, &["--port"]),
    #[arg(long)]
    schedule: Option<String> = v(o, &["--schedule"]),
    #[arg(long)]
    tcp: Vec<String> = vs(o, "--tcp"),
    #[arg(long = "external-name")]
    external_name: Option<String> = v(o, &["--external-name"]),
    #[arg(long)]
    clusterip: Option<String> = v(o, &["--clusterip"]),
    #[arg(long)]
    from: Option<String> = v(o, &["--from"]),
    #[arg(long = "node-port")]
    node_port: Option<String> = v(o, &["--node-port"]),
    /// `create secret generic --type`.
    #[arg(long = "type")]
    secret_type: Option<String> = v(o, &["--type"]),
    /// `create token --audience` (repeatable).
    #[arg(long)]
    audience: Vec<String> = vs(o, "--audience"),
    #[arg(long)]
    rule: Vec<String> = vs(o, "--rule"),
    #[arg(long)]
    class: Option<String> = v(o, &["--class"]),
    #[arg(long)]
    annotation: Vec<String> = vs(o, "--annotation"),
    #[arg(long)]
    verb: Vec<String> = vs(o, "--verb"),
    #[arg(long)]
    resource: Vec<String> = vs(o, "--resource"),
    #[arg(long = "resource-name")]
    resource_name: Vec<String> = vs(o, "--resource-name"),
    #[arg(long)]
    role: Option<String> = v(o, &["--role"]),
    #[arg(long)]
    clusterrole: Option<String> = v(o, &["--clusterrole"]),
    #[arg(long)]
    group: Vec<String> = vs(o, "--group"),
    #[arg(long)]
    serviceaccount: Vec<String> = vs(o, "--serviceaccount"),
    #[arg(long)]
    hard: Vec<String> = vs(o, "--hard"),
    #[arg(long)]
    value: Option<String> = v(o, &["--value"]),
    #[arg(long)]
    description: Option<String> = v(o, &["--description"]),
    #[arg(long = "global-default")]
    global_default: bool = b(o, &["--global-default"]),
    #[arg(long = "preemption-policy")]
    preemption_policy: Option<String> = v(o, &["--preemption-policy"]),
    #[arg(long = "min-available")]
    min_available: Option<String> = v(o, &["--min-available"]),
    #[arg(long = "max-unavailable")]
    max_unavailable: Option<String> = v(o, &["--max-unavailable"]),
    args: Vec<String> = pos(o),
    /// Command after `--` (create job).
    #[arg(last = true)]
    command_args: Vec<String> = after(o),
});
typed_args!(ApplyArgs, "kubectl-oxide apply", CommonArgs, |o| {
    #[arg(long)]
    force: bool = b(o, &["--force"]),
    #[arg(long = "server-side")]
    server_side: bool = b(o, &["--server-side"]),
    #[arg(long)]
    prune: bool = b(o, &["--prune"]),
    /// `--all` with `--prune`: prune without a label selector
    /// (still only last-applied objects, #142).
    #[arg(long)]
    all: bool = b(o, &["--all"]),
    /// `--prune-allowlist group/version/kind,...` (repeatable).
    #[arg(long = "prune-allowlist")]
    prune_allowlist: Vec<String> = vs(o, "--prune-allowlist"),
    #[arg(long = "force-conflicts")]
    force_conflicts: bool = b(o, &["--force-conflicts"]),
    #[arg(short = 'R', long)]
    recursive: bool = b(o, &["--recursive", "-R"]),
    #[arg(short, long)]
    kustomize: Option<String> = v(o, &["-k", "--kustomize"]),
    #[arg(long = "field-manager")]
    field_manager: Option<String> = v(o, &["--field-manager"]),
    args: Vec<String> = pos(o),
});
typed_args!(DeleteArgs, "kubectl-oxide delete", CommonArgs, |o| {
    #[arg(long)]
    all: bool = b(o, &["--all"]),
    /// --now: grace period 0 (like --force without the warning).
    #[arg(long)]
    now: bool = b(o, &["--now"]),
    #[arg(long)]
    force: bool = b(o, &["--force"]),
    #[arg(long = "grace-period")]
    grace_period: Option<String> = v(o, &["--grace-period"]),
    #[arg(short = 'R', long)]
    recursive: bool = b(o, &["--recursive", "-R"]),
    #[arg(short, long)]
    kustomize: Option<String> = v(o, &["-k", "--kustomize"]),
    /// --cascade background|foreground|orphan (default background).
    #[arg(long)]
    cascade: Option<String> = v(o, &["--cascade"]),
    /// --wait[=true|false]: unset waits (upstream default true).
    #[arg(long)]
    wait: Option<bool> = ob(o, "--wait"),
    /// --timeout duration for the wait; 0/absent waits (nearly)
    /// forever upstream (168h), not "no wait".
    #[arg(long)]
    timeout: Option<String> = v(o, &["--timeout"]),
    resources: Vec<String> = pos(o),
});
typed_args!(ReplaceArgs, "kubectl-oxide replace", CommonArgs, |o| {
    #[arg(long)]
    force: bool = b(o, &["--force"]),
    args: Vec<String> = pos(o),
});
typed_args!(PatchArgs, "kubectl-oxide patch", CommonArgs, |o| {
    #[arg(short, long)]
    patch: Option<String> = v(o, &["-p", "--patch"]),
    #[arg(long = "patch-file")]
    patch_file: Option<String> = v(o, &["--patch-file"]),
    #[arg(long)]
    subresource: Option<String> = v(o, &["--subresource"]),
    #[arg(long = "type")]
    patch_type: Option<String> = v(o, &["--type"]),
    args: Vec<String> = pos(o),
});
typed_args!(ScaleArgs, "kubectl-oxide scale", CommonArgs, |o| {
    #[arg(long)]
    replicas: Option<String> = v(o, &["--replicas"]),
    #[arg(long = "current-replicas")]
    current_replicas: Option<String> = v(o, &["--current-replicas"]),
    #[arg(long = "resource-version")]
    resource_version: Option<String> = v(o, &["--resource-version"]),
    args: Vec<String> = pos(o),
});
typed_args!(ExposeArgs, "kubectl-oxide expose", CommonArgs, |o| {
    #[arg(long)]
    port: Option<String> = v(o, &["--port"]),
    #[arg(long = "target-port")]
    target_port: Option<String> = v(o, &["--target-port"]),
    #[arg(long = "type")]
    service_type: Option<String> = v(o, &["--type"]),
    #[arg(long)]
    name: Option<String> = v(o, &["--name"]),
    #[arg(long)]
    protocol: Option<String> = v(o, &["--protocol"]),
    args: Vec<String> = pos(o),
});
typed_args!(RunArgs, "kubectl-oxide run", CommonArgs, |o| {
    #[arg(long)]
    image: Option<String> = v(o, &["--image"]),
    #[arg(long)]
    restart: Option<String> = v(o, &["--restart"]),
    #[arg(long)]
    port: Option<String> = v(o, &["--port"]),
    /// `--command`: args after `--` are the full command.
    #[arg(long = "command")]
    command_only: bool = b(o, &["--command"]),
    #[arg(long)]
    rm: bool = b(o, &["--rm"]),
    #[arg(long)]
    env: Vec<String> = vs(o, "--env"),
    #[arg(long)]
    expose: bool = b(o, &["--expose"]),
    #[arg(long)]
    overrides: Option<String> = v(o, &["--overrides"]),
    #[arg(short = 'i', long)]
    stdin: bool = b(o, &["-i", "--stdin", "-it", "-ti"]),
    #[arg(short, long)]
    tty: bool = b(o, &["-t", "--tty", "-it", "-ti"]),
    #[arg(long)]
    labels: Option<String> = v(o, &["--labels"]),
    args: Vec<String> = pos(o),
    #[arg(last = true)]
    command_args: Vec<String> = after(o),
});
typed_args!(AutoscaleArgs, "kubectl-oxide autoscale", CommonArgs, |o| {
    #[arg(long)]
    min: Option<String> = v(o, &["--min"]),
    #[arg(long)]
    max: Option<String> = v(o, &["--max"]),
    #[arg(long = "cpu-percent")]
    cpu_percent: Option<String> = v(o, &["--cpu-percent"]),
    #[arg(long)]
    name: Option<String> = v(o, &["--name"]),
    args: Vec<String> = pos(o),
});
typed_args!(WaitArgs, "kubectl-oxide wait", CommonArgs, |o| {
    #[arg(long = "for")]
    for_condition: Option<String> = v(o, &["--for"]),
    #[arg(long)]
    timeout: Option<String> = v(o, &["--timeout"]),
    args: Vec<String> = pos(o),
});
typed_args!(LabelArgs, "kubectl-oxide label", CommonArgs, |o| {
    #[arg(long)]
    overwrite: bool = b(o, &["--overwrite"]),
    #[arg(long)]
    all: bool = b(o, &["--all"]),
    args: Vec<String> = pos(o),
});
typed_args!(AnnotateArgs, "kubectl-oxide annotate", CommonArgs, |o| {
    #[arg(long)]
    overwrite: bool = b(o, &["--overwrite"]),
    #[arg(long)]
    all: bool = b(o, &["--all"]),
    args: Vec<String> = pos(o),
});
typed_args!(EditArgs, "kubectl-oxide edit", CommonArgs, |o| {
    args: Vec<String> = pos(o),
});
typed_args!(DiffArgs, "kubectl-oxide diff", CommonArgs, |o| {
    #[arg(short = 'R', long)]
    recursive: bool = b(o, &["--recursive", "-R"]),
    #[arg(short, long)]
    kustomize: Option<String> = v(o, &["-k", "--kustomize"]),
    /// Server-side apply dry-run for the merged object (#142).
    #[arg(long = "server-side")]
    server_side: bool = b(o, &["--server-side"]),
    #[arg(long = "force-conflicts")]
    force_conflicts: bool = b(o, &["--force-conflicts"]),
    #[arg(long = "field-manager")]
    field_manager: Option<String> = v(o, &["--field-manager"]),
    args: Vec<String> = pos(o),
});

// rollout status|history|restart|pause|resume|undo
macro_rules! rollout_args {
    ($name:ident, $cmd:literal) => {
        typed_args!($name, $cmd, CommonArgs, |o| {
            #[arg(long)]
            timeout: Option<String> = v(o, &["--timeout"]),
            #[arg(long = "to-revision")]
            to_revision: Option<String> = v(o, &["--to-revision"]),
            #[arg(long)]
            revision: Option<String> = v(o, &["--revision"]),
            args: Vec<String> = pos_skip(o, 1),
        });
    };
}
rollout_args!(RolloutStatusArgs, "kubectl-oxide rollout status");
rollout_args!(RolloutHistoryArgs, "kubectl-oxide rollout history");
rollout_args!(RolloutRestartArgs, "kubectl-oxide rollout restart");
rollout_args!(RolloutPauseArgs, "kubectl-oxide rollout pause");
rollout_args!(RolloutResumeArgs, "kubectl-oxide rollout resume");
rollout_args!(RolloutUndoArgs, "kubectl-oxide rollout undo");
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum RolloutCommand {
    Status(RolloutStatusArgs),
    History(RolloutHistoryArgs),
    Restart(RolloutRestartArgs),
    Pause(RolloutPauseArgs),
    Resume(RolloutResumeArgs),
    Undo(RolloutUndoArgs),
}
impl RolloutCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.first().map(|s| s.as_str()) {
            Some("history") => Self::History(RolloutHistoryArgs::from_opts(o)),
            Some("restart") => Self::Restart(RolloutRestartArgs::from_opts(o)),
            Some("pause") => Self::Pause(RolloutPauseArgs::from_opts(o)),
            Some("resume") => Self::Resume(RolloutResumeArgs::from_opts(o)),
            Some("undo") => Self::Undo(RolloutUndoArgs::from_opts(o)),
            _ => Self::Status(RolloutStatusArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::Status(_) => "status",
            Self::History(_) => "history",
            Self::Restart(_) => "restart",
            Self::Pause(_) => "pause",
            Self::Resume(_) => "resume",
            Self::Undo(_) => "undo",
        }
    }
    pub fn timeout(&self) -> Option<&str> {
        match self {
            Self::Status(a) => a.timeout.as_deref(),
            Self::History(a) => a.timeout.as_deref(),
            Self::Restart(a) => a.timeout.as_deref(),
            Self::Pause(a) => a.timeout.as_deref(),
            Self::Resume(a) => a.timeout.as_deref(),
            Self::Undo(a) => a.timeout.as_deref(),
        }
    }
    pub fn to_revision(&self) -> Option<&str> {
        match self {
            Self::Status(a) => a.to_revision.as_deref(),
            Self::History(a) => a.to_revision.as_deref(),
            Self::Restart(a) => a.to_revision.as_deref(),
            Self::Pause(a) => a.to_revision.as_deref(),
            Self::Resume(a) => a.to_revision.as_deref(),
            Self::Undo(a) => a.to_revision.as_deref(),
        }
    }
    pub fn revision(&self) -> Option<&str> {
        match self {
            Self::Status(a) => a.revision.as_deref(),
            Self::History(a) => a.revision.as_deref(),
            Self::Restart(a) => a.revision.as_deref(),
            Self::Pause(a) => a.revision.as_deref(),
            Self::Resume(a) => a.revision.as_deref(),
            Self::Undo(a) => a.revision.as_deref(),
        }
    }
    pub fn args(&self) -> &[String] {
        match self {
            Self::Status(a) => &a.args,
            Self::History(a) => &a.args,
            Self::Restart(a) => &a.args,
            Self::Pause(a) => &a.args,
            Self::Resume(a) => &a.args,
            Self::Undo(a) => &a.args,
        }
    }
}

// set image|env|resources
macro_rules! set_args {
    ($name:ident, $cmd:literal) => {
        typed_args!($name, $cmd, CommonArgs, |o| {
            #[arg(long)]
            limits: Option<String> = v(o, &["--limits"]),
            #[arg(long)]
            requests: Option<String> = v(o, &["--requests"]),
            #[arg(long)]
            from: Option<String> = v(o, &["--from"]),
            #[arg(long)]
            group: Vec<String> = vs(o, "--group"),
            #[arg(long)]
            serviceaccount: Vec<String> = vs(o, "--serviceaccount"),
            args: Vec<String> = pos_skip(o, 1),
        });
    };
}
set_args!(SetImageArgs, "kubectl-oxide set image");
// `set env|resources -c/--containers NAME[,NAME...]` selects the
// containers to update (upstream); `*` means all.
macro_rules! set_container_args {
    ($name:ident, $cmd:literal) => {
        typed_args!($name, $cmd, CommonArgs, |o| {
            #[arg(long)]
            limits: Option<String> = v(o, &["--limits"]),
            #[arg(long)]
            requests: Option<String> = v(o, &["--requests"]),
            #[arg(long)]
            from: Option<String> = v(o, &["--from"]),
            #[arg(long)]
            group: Vec<String> = vs(o, "--group"),
            #[arg(long)]
            serviceaccount: Vec<String> = vs(o, "--serviceaccount"),
            #[arg(short = 'c', long = "containers")]
            containers: Option<String> = v(o, &["-c", "--containers"]),
            #[arg(long)]
            list: bool = b(o, &["--list"]),
            #[arg(long)]
            resolve: bool = b(o, &["--resolve"]),
            #[arg(long)]
            all: bool = b(o, &["--all"]),
            args: Vec<String> = pos_skip(o, 1),
        });
    };
}
set_container_args!(SetEnvArgs, "kubectl-oxide set env");
set_container_args!(SetResourcesArgs, "kubectl-oxide set resources");
set_args!(SetSelectorArgs, "kubectl-oxide set selector");
set_args!(SetSubjectArgs, "kubectl-oxide set subject");
set_args!(SetServiceAccountArgs, "kubectl-oxide set serviceaccount");
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum SetCommand {
    Image(SetImageArgs),
    Env(SetEnvArgs),
    Resources(SetResourcesArgs),
    Selector(SetSelectorArgs),
    Subject(SetSubjectArgs),
    ServiceAccount(SetServiceAccountArgs),
}
impl SetCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.first().map(|s| s.as_str()) {
            Some("env") => Self::Env(SetEnvArgs::from_opts(o)),
            Some("resources") => Self::Resources(SetResourcesArgs::from_opts(o)),
            Some("selector") => Self::Selector(SetSelectorArgs::from_opts(o)),
            Some("subject") => Self::Subject(SetSubjectArgs::from_opts(o)),
            Some("serviceaccount" | "sa") => {
                Self::ServiceAccount(SetServiceAccountArgs::from_opts(o))
            }
            _ => Self::Image(SetImageArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::Image(_) => "image",
            Self::Env(_) => "env",
            Self::Resources(_) => "resources",
            Self::Selector(_) => "selector",
            Self::Subject(_) => "subject",
            Self::ServiceAccount(_) => "serviceaccount",
        }
    }
    pub fn limits(&self) -> Option<&str> {
        match self {
            Self::Image(a) => a.limits.as_deref(),
            Self::Env(a) => a.limits.as_deref(),
            Self::Resources(a) => a.limits.as_deref(),
            Self::Selector(a) => a.limits.as_deref(),
            Self::Subject(a) => a.limits.as_deref(),
            Self::ServiceAccount(a) => a.limits.as_deref(),
        }
    }
    pub fn requests(&self) -> Option<&str> {
        match self {
            Self::Image(a) => a.requests.as_deref(),
            Self::Env(a) => a.requests.as_deref(),
            Self::Resources(a) => a.requests.as_deref(),
            Self::Selector(a) => a.requests.as_deref(),
            Self::Subject(a) => a.requests.as_deref(),
            Self::ServiceAccount(a) => a.requests.as_deref(),
        }
    }
    pub fn from(&self) -> Option<&str> {
        match self {
            Self::Image(a) => a.from.as_deref(),
            Self::Env(a) => a.from.as_deref(),
            Self::Resources(a) => a.from.as_deref(),
            Self::Selector(a) => a.from.as_deref(),
            Self::Subject(a) => a.from.as_deref(),
            Self::ServiceAccount(a) => a.from.as_deref(),
        }
    }
    pub fn groups(&self) -> &[String] {
        match self {
            Self::Image(a) => &a.group,
            Self::Env(a) => &a.group,
            Self::Resources(a) => &a.group,
            Self::Selector(a) => &a.group,
            Self::Subject(a) => &a.group,
            Self::ServiceAccount(a) => &a.group,
        }
    }
    pub fn serviceaccounts(&self) -> &[String] {
        match self {
            Self::Image(a) => &a.serviceaccount,
            Self::Env(a) => &a.serviceaccount,
            Self::Resources(a) => &a.serviceaccount,
            Self::Selector(a) => &a.serviceaccount,
            Self::Subject(a) => &a.serviceaccount,
            Self::ServiceAccount(a) => &a.serviceaccount,
        }
    }
    pub fn args(&self) -> &[String] {
        match self {
            Self::Image(a) => &a.args,
            Self::Env(a) => &a.args,
            Self::Resources(a) => &a.args,
            Self::Selector(a) => &a.args,
            Self::Subject(a) => &a.args,
            Self::ServiceAccount(a) => &a.args,
        }
    }
    pub fn env_list(&self) -> bool {
        matches!(self, Self::Env(a) if a.list)
    }
    pub fn env_resolve(&self) -> bool {
        matches!(self, Self::Env(a) if a.resolve)
    }
    pub fn env_all(&self) -> bool {
        matches!(self, Self::Env(a) if a.all)
    }
    pub fn containers(&self) -> Option<&str> {
        match self {
            Self::Env(a) => a.containers.as_deref(),
            Self::Resources(a) => a.containers.as_deref(),
            _ => None,
        }
    }
}

// ---- pod / node commands ----

typed_args!(LogsArgs, "kubectl-oxide logs", CommonArgs, |o| {
    #[arg(short, long)]
    container: Option<String> = v(o, &["-c", "--container"]),
    /// `-f`/`--follow` (parser rewrites `-f` to `--follow` in rest;
    /// clap short omitted: `-f` is `--filename` in CommonArgs).
    #[arg(long)]
    follow: bool = b(o, &["--follow", "-f"]),
    #[arg(short, long)]
    previous: bool = b(o, &["-p", "--previous"]),
    #[arg(long)]
    timestamps: bool = b(o, &["--timestamps"]),
    #[arg(long = "all-containers")]
    all_containers: bool = b(o, &["--all-containers"]),
    #[arg(long)]
    prefix: bool = b(o, &["--prefix"]),
    #[arg(long)]
    tail: Option<String> = v(o, &["--tail"]),
    #[arg(long)]
    since: Option<String> = v(o, &["--since"]),
    #[arg(long = "since-time")]
    since_time: Option<String> = v(o, &["--since-time"]),
    #[arg(long = "limit-bytes")]
    limit_bytes: Option<String> = v(o, &["--limit-bytes"]),
    #[arg(long = "ignore-errors")]
    ignore_errors: bool = b(o, &["--ignore-errors"]),
    #[arg(long = "max-log-requests")]
    max_log_requests: Option<String> = v(o, &["--max-log-requests"]),
    #[arg(skip)]
    pod: Option<String> = pos(o).into_iter().next(),
    args: Vec<String> = pos(o),
});
typed_args!(ExecArgs, "kubectl-oxide exec", CommonArgs, |o| {
    #[arg(short, long)]
    container: Option<String> = v(o, &["-c", "--container"]),
    #[arg(short = 'i', long)]
    stdin: bool = b(o, &["-i", "--stdin", "-it", "-ti"]),
    #[arg(short, long)]
    tty: bool = b(o, &["-t", "--tty", "-it", "-ti"]),
    args: Vec<String> = pos(o),
    #[arg(last = true)]
    command_args: Vec<String> = after(o),
});
typed_args!(AttachArgs, "kubectl-oxide attach", CommonArgs, |o| {
    #[arg(short, long)]
    container: Option<String> = v(o, &["-c", "--container"]),
    #[arg(short = 'i', long)]
    stdin: bool = b(o, &["-i", "--stdin", "-it", "-ti"]),
    #[arg(short, long)]
    tty: bool = b(o, &["-t", "--tty", "-it", "-ti"]),
    args: Vec<String> = pos(o),
});
typed_args!(PortForwardArgs, "kubectl-oxide port-forward", CommonArgs, |o| {
    #[arg(long)]
    address: Option<String> = v(o, &["--address"]),
    args: Vec<String> = pos(o),
});
typed_args!(CpArgs, "kubectl-oxide cp", CommonArgs, |o| {
    #[arg(short, long)]
    container: Option<String> = v(o, &["-c", "--container"]),
    args: Vec<String> = pos(o),
});
typed_args!(DebugArgs, "kubectl-oxide debug", CommonArgs, |o| {
    #[arg(long)]
    image: Option<String> = v(o, &["--image"]),
    #[arg(long = "copy-to")]
    copy_to: Option<String> = v(o, &["--copy-to"]),
    #[arg(long)]
    target: Option<String> = v(o, &["--target"]),
    #[arg(long = "share-processes")]
    share_processes: bool = b(o, &["--share-processes"]),
    #[arg(long)]
    profile: Option<String> = v(o, &["--profile"]),
    #[arg(long = "same-node")]
    same_node: bool = b(o, &["--same-node"]),
    #[arg(short, long)]
    container: Option<String> = v(o, &["-c", "--container"]),
    #[arg(short = 'i', long)]
    stdin: bool = b(o, &["-i", "--stdin", "-it", "-ti"]),
    #[arg(short, long)]
    tty: bool = b(o, &["-t", "--tty", "-it", "-ti"]),
    args: Vec<String> = pos(o),
    #[arg(last = true)]
    command_args: Vec<String> = after(o),
});
typed_args!(ProxyArgs, "kubectl-oxide proxy", CommonArgs, |o| {
    #[arg(long)]
    port: Option<String> = v(o, &["--port"]),
    #[arg(long)]
    address: Option<String> = v(o, &["--address"]),
    #[arg(long = "reject-paths")]
    reject_paths: Option<String> = v(o, &["--reject-paths"]),
    #[arg(long = "api-prefix")]
    api_prefix: Option<String> = v(o, &["--api-prefix"]),
    args: Vec<String> = pos(o),
});
typed_args!(CordonArgs, "kubectl-oxide cordon", CommonArgs, |o| {
    args: Vec<String> = pos(o),
});
typed_args!(UncordonArgs, "kubectl-oxide uncordon", CommonArgs, |o| {
    args: Vec<String> = pos(o),
});
typed_args!(DrainArgs, "kubectl-oxide drain", CommonArgs, |o| {
    #[arg(long = "ignore-daemonsets")]
    ignore_daemonsets: bool = b(o, &["--ignore-daemonsets"]),
    #[arg(long = "delete-emptydir-data")]
    delete_emptydir_data: bool = b(o, &["--delete-emptydir-data"]),
    #[arg(long)]
    force: bool = b(o, &["--force"]),
    #[arg(long)]
    timeout: Option<String> = v(o, &["--timeout"]),
    #[arg(long = "grace-period")]
    grace_period: Option<String> = v(o, &["--grace-period"]),
    #[arg(long = "disable-eviction")]
    disable_eviction: bool = b(o, &["--disable-eviction"]),
    #[arg(long = "pod-selector")]
    pod_selector: Option<String> = v(o, &["--pod-selector"]),
    #[arg(long = "skip-wait-for-delete-timeout")]
    skip_wait_for_delete_timeout: Option<String> = v(o, &["--skip-wait-for-delete-timeout"]),
    args: Vec<String> = pos(o),
});
typed_args!(TaintArgs, "kubectl-oxide taint", CommonArgs, |o| {
    #[arg(long)]
    overwrite: bool = b(o, &["--overwrite"]),
    #[arg(long)]
    all: bool = b(o, &["--all"]),
    args: Vec<String> = pos(o),
});

// certificate approve|deny
typed_args!(CertificateApproveArgs, "kubectl-oxide certificate approve", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(CertificateDenyArgs, "kubectl-oxide certificate deny", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum CertificateCommand {
    Approve(CertificateApproveArgs),
    Deny(CertificateDenyArgs),
}
impl CertificateCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.first().map(|s| s.as_str()) {
            Some("deny") => Self::Deny(CertificateDenyArgs::from_opts(o)),
            _ => Self::Approve(CertificateApproveArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::Approve(_) => "approve",
            Self::Deny(_) => "deny",
        }
    }
    pub fn args(&self) -> &[String] {
        match self {
            Self::Approve(a) => &a.args,
            Self::Deny(a) => &a.args,
        }
    }
}

// ---- config subcommands ----

typed_args!(ConfigViewArgs, "kubectl-oxide config view", CommonArgs, |o| {
    #[arg(long)]
    minify: bool = b(o, &["--minify"]),
    #[arg(long)]
    flatten: bool = b(o, &["--flatten"]),
    #[arg(long)]
    raw: bool = b(o, &["--raw"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KubercViewArgs, "kubectl-oxide kuberc view", CommonArgs, |o| {
    #[arg(long)]
    kuberc: Option<String> = v(o, &["--kuberc"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KubercSetArgs, "kubectl-oxide kuberc set", CommonArgs, |o| {
    #[arg(long)]
    section: Option<String> = v(o, &["--section"]),
    #[arg(long)]
    command: Option<String> = v(o, &["--command"]),
    #[arg(long)]
    option: Option<String> = v(o, &["--option"]),
    #[arg(long)]
    kuberc: Option<String> = v(o, &["--kuberc"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigCurrentContextArgs, "kubectl-oxide config current-context", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigGetContextsArgs, "kubectl-oxide config get-contexts", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigUseContextArgs, "kubectl-oxide config use-context", CommonArgs, |o| {
    // Not a config use-context flag (rejected by the front-end);
    // kept as a field for dispatch compatibility.
    #[arg(skip)]
    current: bool = b(o, &["--current"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigSetContextArgs, "kubectl-oxide config set-context", CommonArgs, |o| {
    #[arg(long)]
    current: bool = b(o, &["--current"]),
    /// `--cluster/--user/--namespace` are consumed as globals by the
    /// front-end parser; fields fall back to those values.
    #[arg(skip)]
    cluster_name: Option<String> = v(o, &["--cluster"]).or_else(|| o.cluster.clone()),
    #[arg(skip)]
    user_name: Option<String> = v(o, &["--user"]).or_else(|| o.user.clone()),
    #[arg(skip)]
    namespace_name: Option<String> = v(o, &["--namespace"]).or_else(|| o.namespace.clone()),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigDeleteContextArgs, "kubectl-oxide config delete-context", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigRenameContextArgs, "kubectl-oxide config rename-context", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigSetClusterArgs, "kubectl-oxide config set-cluster", CommonArgs, |o| {
    #[arg(long = "embed-certs")]
    embed_certs: bool = b(o, &["--embed-certs"]),
    #[arg(long = "proxy-url")]
    proxy_url: Option<String> = v(o, &["--proxy-url"]),
    #[arg(skip)]
    server_url: Option<String> = v(o, &["--server"]).or_else(|| o.server.clone()),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigSetCredentialsArgs, "kubectl-oxide config set-credentials", CommonArgs, |o| {
    #[arg(long = "embed-certs")]
    embed_certs: bool = b(o, &["--embed-certs"]),
    #[arg(long)]
    username: Option<String> = v(o, &["--username"]),
    #[arg(long)]
    password: Option<String> = v(o, &["--password"]),
    #[arg(skip)]
    token_value: Option<String> = v(o, &["--token"]).or_else(|| o.token.clone()),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigUnsetArgs, "kubectl-oxide config unset", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigGetClustersArgs, "kubectl-oxide config get-clusters", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigGetUsersArgs, "kubectl-oxide config get-users", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigSetArgs, "kubectl-oxide config set", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigDeleteClusterArgs, "kubectl-oxide config delete-cluster", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigDeleteUserArgs, "kubectl-oxide config delete-user", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum ConfigCommand {
    View(ConfigViewArgs),
    CurrentContext(ConfigCurrentContextArgs),
    GetContexts(ConfigGetContextsArgs),
    UseContext(ConfigUseContextArgs),
    SetContext(ConfigSetContextArgs),
    DeleteContext(ConfigDeleteContextArgs),
    RenameContext(ConfigRenameContextArgs),
    SetCluster(ConfigSetClusterArgs),
    SetCredentials(ConfigSetCredentialsArgs),
    Unset(ConfigUnsetArgs),
    GetClusters(ConfigGetClustersArgs),
    GetUsers(ConfigGetUsersArgs),
    Set(ConfigSetArgs),
    DeleteCluster(ConfigDeleteClusterArgs),
    DeleteUser(ConfigDeleteUserArgs),
}
#[allow(dead_code)]
impl ConfigCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.first().map(|s| s.as_str()) {
            Some("current-context") => Self::CurrentContext(ConfigCurrentContextArgs::from_opts(o)),
            Some("get-contexts") => Self::GetContexts(ConfigGetContextsArgs::from_opts(o)),
            Some("use-context") => Self::UseContext(ConfigUseContextArgs::from_opts(o)),
            Some("set-context") => Self::SetContext(ConfigSetContextArgs::from_opts(o)),
            Some("delete-context") => Self::DeleteContext(ConfigDeleteContextArgs::from_opts(o)),
            Some("rename-context") => Self::RenameContext(ConfigRenameContextArgs::from_opts(o)),
            Some("set-cluster") => Self::SetCluster(ConfigSetClusterArgs::from_opts(o)),
            Some("set-credentials") => Self::SetCredentials(ConfigSetCredentialsArgs::from_opts(o)),
            Some("unset") => Self::Unset(ConfigUnsetArgs::from_opts(o)),
            Some("get-clusters") => Self::GetClusters(ConfigGetClustersArgs::from_opts(o)),
            Some("get-users") => Self::GetUsers(ConfigGetUsersArgs::from_opts(o)),
            Some("set") => Self::Set(ConfigSetArgs::from_opts(o)),
            Some("delete-cluster") => Self::DeleteCluster(ConfigDeleteClusterArgs::from_opts(o)),
            Some("delete-user") => Self::DeleteUser(ConfigDeleteUserArgs::from_opts(o)),
            _ => Self::View(ConfigViewArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::View(_) => "view",
            Self::CurrentContext(_) => "current-context",
            Self::GetContexts(_) => "get-contexts",
            Self::UseContext(_) => "use-context",
            Self::SetContext(_) => "set-context",
            Self::DeleteContext(_) => "delete-context",
            Self::RenameContext(_) => "rename-context",
            Self::SetCluster(_) => "set-cluster",
            Self::SetCredentials(_) => "set-credentials",
            Self::Unset(_) => "unset",
            Self::GetClusters(_) => "get-clusters",
            Self::GetUsers(_) => "get-users",
            Self::Set(_) => "set",
            Self::DeleteCluster(_) => "delete-cluster",
            Self::DeleteUser(_) => "delete-user",
        }
    }
}

// ---- tools (stern/tree/capacity/ctx/ns/popeye/conform/kubecm) ----

typed_args!(SternArgs, "kubectl-oxide stern", SternCommonArgs, |o| {
    /// Container regex; `--container` wins over `-c` (existing order).
    #[arg(short, long)]
    container: Option<String> = v(o, &["--container", "-c"]),
    #[arg(long)]
    since: Option<String> = v(o, &["--since"]),
    #[arg(long)]
    tail: Option<String> = v(o, &["--tail"]),
    #[arg(short, long)]
    timestamps: bool = b(o, &["--timestamps", "-t", "-ft", "-tf"]),
    #[arg(short, long)]
    follow: bool = b(o, &["--follow", "-f", "-ft", "-tf"]),
    #[arg(long = "no-follow")]
    no_follow: bool = b(o, &["--no-follow"]),
    #[arg(long)]
    include: Vec<String> = vs(o, "--include"),
    #[arg(long)]
    exclude: Vec<String> = vs(o, "--exclude"),
    args: Vec<String> = pos(o),
});
typed_args!(TreeArgs, "kubectl-oxide tree", ToolCommonArgs, |o| {
    args: Vec<String> = pos(o),
});
typed_args!(CapacityArgs, "kubectl-oxide capacity", ToolCommonArgs, |o| {
    #[arg(long)]
    util: bool = b(o, &["--util"]),
    #[arg(long)]
    pods: bool = b(o, &["--pods"]),
    args: Vec<String> = pos(o),
});
typed_args!(PopeyeArgs, "kubectl-oxide popeye", ToolCommonArgs, |o| {
    args: Vec<String> = pos(o),
});

/// ctx/ns exact-match flag scan, replicating the manual loop these
/// commands used: `-d` swallows every following name, `--flag=value`
/// forms are invalid, anything else flag-shaped is invalid.
pub(crate) struct CtxNsParse {
    pub(crate) delete: Vec<String>,
    pub(crate) unset: bool,
    pub(crate) current: bool,
    pub(crate) args: Vec<String>,
    pub(crate) invalid_flag: Option<String>,
}
pub(crate) fn parse_ctx_ns(o: &GlobalOpts, namespace_mode: bool) -> CtxNsParse {
    let mut out = CtxNsParse {
        delete: Vec::new(),
        unset: false,
        current: false,
        args: Vec::new(),
        invalid_flag: None,
    };
    let mut iter = o.rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            // After `--` every token is a name, even flag-shaped.
            "--" => out.args.extend(iter.by_ref().cloned()),
            "-d" | "--delete" if !namespace_mode => {
                out.delete
                    .extend(iter.by_ref().filter(|a| a.as_str() != "--").cloned());
            }
            "-u" | "--unset" => out.unset = true,
            "-c" | "--current" => out.current = true,
            "-" => out.args.push("-".into()),
            _ if arg.starts_with('-') && arg.len() > 1 => {
                if out.invalid_flag.is_none() {
                    out.invalid_flag = Some(arg.clone());
                }
            }
            _ => out.args.push(arg.clone()),
        }
    }
    out
}

typed_args!(CtxArgs, "kubectl-oxide ctx", CtxNsCommonArgs, |o| {
    /// Names after `-d/--delete` (all following args).
    #[arg(skip)]
    delete: Vec<String> = parse_ctx_ns(o, false).delete,
    #[arg(short = 'd', long = "delete")]
    delete_flag: bool = b(o, &["-d", "--delete"]),
    #[arg(short, long)]
    unset: bool = parse_ctx_ns(o, false).unset,
    #[arg(short, long)]
    current: bool = parse_ctx_ns(o, false).current,
    #[arg(skip)]
    invalid_flag: Option<String> = parse_ctx_ns(o, false).invalid_flag,
    args: Vec<String> = parse_ctx_ns(o, false).args,
});
typed_args!(NsArgs, "kubectl-oxide ns", CtxNsCommonArgs, |o| {
    #[arg(short, long)]
    unset: bool = parse_ctx_ns(o, true).unset,
    #[arg(short, long)]
    current: bool = parse_ctx_ns(o, true).current,
    #[arg(skip)]
    invalid_flag: Option<String> = parse_ctx_ns(o, true).invalid_flag,
    args: Vec<String> = parse_ctx_ns(o, true).args,
});

typed_args!(ConformArgs, "kubectl-oxide conform", ConformCommonArgs, |o| {
    #[arg(long)]
    live: bool = b(o, &["--live", "-live"]),
    #[arg(long = "ignore-missing-schemas")]
    ignore_missing_schemas: bool = b(o, &["-ignore-missing-schemas", "--ignore-missing-schemas"]),
    #[arg(long)]
    summary: bool = b(o, &["-summary", "--summary"]),
    #[arg(long)]
    strict: bool = b(o, &["-strict", "--strict"]),
    #[arg(long = "kubernetes-version")]
    kubernetes_version: Option<String> = v(o, &["--kubernetes-version", "-kubernetes-version"]),
    #[arg(long = "schema-location")]
    schema_location: Option<String> = v(o, &["--schema-location"]),
    /// Manifest files passed positionally.
    args: Vec<String> = pos(o),
});

typed_args!(KubecmMergeArgs, "kubectl-oxide kubecm merge", KubecmCommonArgs, |o| {
    /// Positional files followed by `-f/--filename` files, the
    /// order cmd_kubecm merged them in.
    #[arg(skip)]
    files: Vec<String> = pos_skip(o, 1).into_iter().chain(o.filename.iter().cloned()).collect(),
    args: Vec<String> = pos_skip(o, 1),
});
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum KubecmCommand {
    Merge(KubecmMergeArgs),
}
#[allow(dead_code)]
impl KubecmCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        Self::Merge(KubecmMergeArgs::from_opts(o))
    }
    pub fn subcommand(&self) -> &'static str {
        "merge"
    }
}

// ---- helm ----
