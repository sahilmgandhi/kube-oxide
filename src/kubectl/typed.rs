// SPDX-License-Identifier: Apache-2.0
//! Typed per-command option structs (#84).
//!
//! The hand-rolled parser in opts.rs remains the argv front-end:
//! kubectl allows global flags anywhere, forwards unknown commands
//! to plugins, and passes `--` through verbatim, none of which clap
//! models directly. `parse_args_for` therefore validates argv
//! (strict unknown-flag errors, per-command flag specs) and then
//! populates [`GlobalOpts::typed`] with the command's typed struct.
//! Dispatch in mod.rs matches on that enum, and command bodies read
//! typed fields instead of `opts.has("--foo")` / `opts.flag("--foo")`
//! string lookups.
//!
//! Each struct is also a clap `Parser`, so the same shape can be
//! parsed from argv directly (`GetArgs::try_parse_from(..)`); that
//! is the migration path if a binary ever drops flags-anywhere.
//! `from_opts` conversion deliberately replicates the exact
//! semantics of the string lookups it replaces (last bool wins,
//! first value wins, short-flag clusters only where the command
//! already accepted them), so wiring this in changes no behavior.

use super::*;
use clap::{Args, Parser};

/// Global flags every kubectl command accepts, as clap models them.
#[derive(Args, Debug, Clone, Default)]
pub struct CommonArgs {
    #[arg(short, long)]
    pub namespace: Option<String>,
    #[arg(short = 'A', long = "all-namespaces")]
    pub all_namespaces: bool,
    #[arg(short, long)]
    pub output: Option<String>,
    #[arg(short = 'l', long)]
    pub selector: Option<String>,
    #[arg(long = "field-selector")]
    pub field_selector: Option<String>,
    #[arg(long = "sort-by")]
    pub sort_by: Option<String>,
    #[arg(long = "show-labels")]
    pub show_labels: bool,
    #[arg(long = "no-headers")]
    pub no_headers: bool,
    #[arg(short, long)]
    pub watch: bool,
    #[arg(long = "watch-only")]
    pub watch_only: bool,
    #[arg(long)]
    pub color: bool,
    #[arg(long = "show-managed-fields")]
    pub show_managed_fields: bool,
    #[arg(long = "ignore-not-found")]
    pub ignore_not_found: bool,
    #[arg(short, long)]
    pub filename: Vec<String>,
    #[arg(long = "dry-run")]
    pub dry_run: Option<String>,
    #[arg(long)]
    pub context: Option<String>,
    #[arg(long)]
    pub kubeconfig: Option<String>,
    #[arg(long)]
    pub cluster: Option<String>,
    #[arg(long)]
    pub user: Option<String>,
    #[arg(long = "as")]
    pub impersonate: Option<String>,
    #[arg(long = "as-group")]
    pub impersonate_groups: Vec<String>,
    #[arg(long)]
    pub token: Option<String>,
    #[arg(long = "insecure-skip-tls-verify")]
    pub insecure: bool,
    #[arg(short, long)]
    pub server: Option<String>,
}

impl From<&GlobalOpts> for CommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            namespace: o.namespace.clone(),
            all_namespaces: o.all_namespaces,
            output: o.output.clone(),
            selector: o.selector.clone(),
            field_selector: o.field_selector.clone(),
            sort_by: o.sort_by.clone(),
            show_labels: o.show_labels,
            no_headers: o.no_headers,
            watch: o.watch,
            watch_only: o.watch_only,
            color: o.color,
            show_managed_fields: o.show_managed_fields,
            ignore_not_found: o.ignore_not_found,
            filename: o.filename.clone(),
            dry_run: o.dry_run.clone(),
            context: o.context.clone(),
            kubeconfig: o.kubeconfig.clone(),
            cluster: o.cluster.clone(),
            user: o.user.clone(),
            impersonate: o.impersonate.clone(),
            impersonate_groups: o.impersonate_groups.clone(),
            token: o.token.clone(),
            insecure: o.insecure,
            server: o.server.clone(),
        }
    }
}

/// Globals helm honors (validate_globals in opts.rs). No `-s`:
/// `helm template -s` is `--show-only`, not `--server`.
#[derive(Args, Debug, Clone, Default)]
pub struct HelmCommonArgs {
    #[arg(short, long)]
    pub namespace: Option<String>,
    #[arg(short = 'A', long = "all-namespaces")]
    pub all_namespaces: bool,
    #[arg(short, long)]
    pub output: Option<String>,
    #[arg(short, long = "filename")]
    pub filename: Vec<String>,
    #[arg(long = "dry-run")]
    pub dry_run: Option<String>,
    #[arg(long = "ignore-not-found")]
    pub ignore_not_found: bool,
    #[arg(long)]
    pub context: Option<String>,
    #[arg(long)]
    pub kubeconfig: Option<String>,
    #[arg(long)]
    pub cluster: Option<String>,
    #[arg(long)]
    pub user: Option<String>,
    #[arg(long = "as")]
    pub impersonate: Option<String>,
    #[arg(long = "as-group")]
    pub impersonate_groups: Vec<String>,
    #[arg(long)]
    pub token: Option<String>,
    #[arg(long)]
    pub server: Option<String>,
}

impl From<&GlobalOpts> for HelmCommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            namespace: o.namespace.clone(),
            all_namespaces: o.all_namespaces,
            output: o.output.clone(),
            filename: o.filename.clone(),
            dry_run: o.dry_run.clone(),
            ignore_not_found: o.ignore_not_found,
            context: o.context.clone(),
            kubeconfig: o.kubeconfig.clone(),
            cluster: o.cluster.clone(),
            user: o.user.clone(),
            impersonate: o.impersonate.clone(),
            impersonate_groups: o.impersonate_groups.clone(),
            token: o.token.clone(),
            server: o.server.clone(),
        }
    }
}

/// Globals stern honors. No `-f`: stern's `-f` is `--follow`.
#[derive(Args, Debug, Clone, Default)]
pub struct SternCommonArgs {
    #[arg(short, long)]
    pub namespace: Option<String>,
    #[arg(short = 'A', long = "all-namespaces")]
    pub all_namespaces: bool,
    #[arg(short = 'l', long)]
    pub selector: Option<String>,
    #[arg(long)]
    pub context: Option<String>,
    #[arg(long)]
    pub kubeconfig: Option<String>,
    #[arg(long)]
    pub cluster: Option<String>,
    #[arg(long)]
    pub user: Option<String>,
    #[arg(long = "as")]
    pub impersonate: Option<String>,
    #[arg(long = "as-group")]
    pub impersonate_groups: Vec<String>,
    #[arg(long)]
    pub token: Option<String>,
    #[arg(short, long)]
    pub server: Option<String>,
}

impl From<&GlobalOpts> for SternCommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            namespace: o.namespace.clone(),
            all_namespaces: o.all_namespaces,
            selector: o.selector.clone(),
            context: o.context.clone(),
            kubeconfig: o.kubeconfig.clone(),
            cluster: o.cluster.clone(),
            user: o.user.clone(),
            impersonate: o.impersonate.clone(),
            impersonate_groups: o.impersonate_groups.clone(),
            token: o.token.clone(),
            server: o.server.clone(),
        }
    }
}

/// Globals tree/capacity/popeye honor.
#[derive(Args, Debug, Clone, Default)]
pub struct ToolCommonArgs {
    #[arg(short, long)]
    pub namespace: Option<String>,
    #[arg(short = 'A', long = "all-namespaces")]
    pub all_namespaces: bool,
    #[arg(short, long)]
    pub output: Option<String>,
    #[arg(long = "no-headers")]
    pub no_headers: bool,
    #[arg(long)]
    pub context: Option<String>,
    #[arg(long)]
    pub kubeconfig: Option<String>,
    #[arg(long)]
    pub cluster: Option<String>,
    #[arg(long)]
    pub user: Option<String>,
    #[arg(long = "as")]
    pub impersonate: Option<String>,
    #[arg(long = "as-group")]
    pub impersonate_groups: Vec<String>,
    #[arg(long)]
    pub token: Option<String>,
    #[arg(short, long)]
    pub server: Option<String>,
}

impl From<&GlobalOpts> for ToolCommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            namespace: o.namespace.clone(),
            all_namespaces: o.all_namespaces,
            output: o.output.clone(),
            no_headers: o.no_headers,
            context: o.context.clone(),
            kubeconfig: o.kubeconfig.clone(),
            cluster: o.cluster.clone(),
            user: o.user.clone(),
            impersonate: o.impersonate.clone(),
            impersonate_groups: o.impersonate_groups.clone(),
            token: o.token.clone(),
            server: o.server.clone(),
        }
    }
}

/// Globals ctx/ns honor.
#[derive(Args, Debug, Clone, Default)]
pub struct CtxNsCommonArgs {
    #[arg(long)]
    pub kubeconfig: Option<String>,
    #[arg(long)]
    pub context: Option<String>,
}

impl From<&GlobalOpts> for CtxNsCommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            kubeconfig: o.kubeconfig.clone(),
            context: o.context.clone(),
        }
    }
}

/// Globals conform/validate honor.
#[derive(Args, Debug, Clone, Default)]
pub struct ConformCommonArgs {
    #[arg(short, long)]
    pub output: Option<String>,
    #[arg(short, long)]
    pub filename: Vec<String>,
    #[arg(long)]
    pub kubeconfig: Option<String>,
    #[arg(long)]
    pub context: Option<String>,
}

impl From<&GlobalOpts> for ConformCommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            output: o.output.clone(),
            filename: o.filename.clone(),
            kubeconfig: o.kubeconfig.clone(),
            context: o.context.clone(),
        }
    }
}

/// Globals kubecm honors.
#[derive(Args, Debug, Clone, Default)]
pub struct KubecmCommonArgs {
    #[arg(short, long)]
    pub output: Option<String>,
    #[arg(short, long)]
    pub filename: Vec<String>,
}

impl From<&GlobalOpts> for KubecmCommonArgs {
    fn from(o: &GlobalOpts) -> Self {
        Self {
            output: o.output.clone(),
            filename: o.filename.clone(),
        }
    }
}

/// Krew honors no kubectl globals.
#[derive(Args, Debug, Clone, Default)]
pub struct NoCommonArgs {}

impl From<&GlobalOpts> for NoCommonArgs {
    fn from(_o: &GlobalOpts) -> Self {
        Self {}
    }
}

// Conversion helpers. These are the one place string flag names
// remain for typed commands; semantics match GlobalOpts::has/flag.
fn b(o: &GlobalOpts, aliases: &[&str]) -> bool {
    aliases.iter().any(|a| o.has(a))
}
/// Optional bool flag: None when never given (api-resources
/// --namespaced distinguishes unset=all from =true/=false).
fn ob(o: &GlobalOpts, name: &str) -> Option<bool> {
    let mut result = None;
    for a in &o.rest {
        if a == name {
            result = Some(true);
        } else if let Some(v) = a.strip_prefix(&format!("{name}=")) {
            result = Some(!matches!(
                v,
                "false" | "False" | "FALSE" | "f" | "F" | "0" | "no"
            ));
        }
    }
    result
}
fn v(o: &GlobalOpts, aliases: &[&str]) -> Option<String> {
    // pflag semantics: the last occurrence in argv order wins,
    // regardless of which alias spelled it.
    let mut result = None;
    let mut iter = o.rest.iter();
    while let Some(arg) = iter.next() {
        if aliases.contains(&arg.as_str()) {
            if let Some(value) = iter.next() {
                result = Some(value.clone());
            }
        } else if let Some((flag, value)) = arg.split_once('=')
            && aliases.contains(&flag)
        {
            result = Some(value.to_string());
        } else if let Some(alias) = aliases
            .iter()
            .find(|a| a.len() == 2 && arg.starts_with(*a) && arg.len() > 2)
        {
            // Attached short value: -cfoo.
            result = Some(arg[alias.len()..].to_string());
        }
    }
    result
}
fn vs(o: &GlobalOpts, name: &str) -> Vec<String> {
    o.flag_all(name)
}
fn pos(o: &GlobalOpts) -> Vec<String> {
    positionals(&o.rest)
}
fn pos_skip(o: &GlobalOpts, n: usize) -> Vec<String> {
    positionals(o.rest.get(n..).unwrap_or(&[]))
}
fn after(o: &GlobalOpts) -> Vec<String> {
    o.after_dashdash.clone()
}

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
    args: Vec<String> = pos_skip(o, 1),
});
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum AuthCommand {
    CanI(AuthCanIArgs),
    Whoami(AuthWhoamiArgs),
}
impl AuthCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.first().map(|s| s.as_str()) {
            Some("whoami") => Self::Whoami(AuthWhoamiArgs::from_opts(o)),
            _ => Self::CanI(AuthCanIArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::CanI(_) => "can-i",
            Self::Whoami(_) => "whoami",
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
fn create_sources(o: &GlobalOpts) -> Vec<CreateSource> {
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
    args: Vec<String> = pos(o),
    /// Command after `--` (create job).
    #[arg(last = true)]
    command_args: Vec<String> = after(o),
});
typed_args!(ApplyArgs, "kubectl-oxide apply", CommonArgs, |o| {
    #[arg(long = "server-side")]
    server_side: bool = b(o, &["--server-side"]),
    #[arg(long)]
    prune: bool = b(o, &["--prune"]),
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
    #[arg(long = "type")]
    patch_type: Option<String> = v(o, &["--type"]),
    args: Vec<String> = pos(o),
});
typed_args!(ScaleArgs, "kubectl-oxide scale", CommonArgs, |o| {
    #[arg(long)]
    replicas: Option<String> = v(o, &["--replicas"]),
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
    args: Vec<String> = pos(o),
});
typed_args!(AnnotateArgs, "kubectl-oxide annotate", CommonArgs, |o| {
    #[arg(long)]
    overwrite: bool = b(o, &["--overwrite"]),
    args: Vec<String> = pos(o),
});
typed_args!(EditArgs, "kubectl-oxide edit", CommonArgs, |o| {
    args: Vec<String> = pos(o),
});
typed_args!(DiffArgs, "kubectl-oxide diff", CommonArgs, |o| {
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
            args: Vec<String> = pos_skip(o, 1),
        });
    };
}
set_args!(SetImageArgs, "kubectl-oxide set image");
set_args!(SetEnvArgs, "kubectl-oxide set env");
set_args!(SetResourcesArgs, "kubectl-oxide set resources");
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum SetCommand {
    Image(SetImageArgs),
    Env(SetEnvArgs),
    Resources(SetResourcesArgs),
}
impl SetCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.first().map(|s| s.as_str()) {
            Some("env") => Self::Env(SetEnvArgs::from_opts(o)),
            Some("resources") => Self::Resources(SetResourcesArgs::from_opts(o)),
            _ => Self::Image(SetImageArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::Image(_) => "image",
            Self::Env(_) => "env",
            Self::Resources(_) => "resources",
        }
    }
    pub fn limits(&self) -> Option<&str> {
        match self {
            Self::Image(a) => a.limits.as_deref(),
            Self::Env(a) => a.limits.as_deref(),
            Self::Resources(a) => a.limits.as_deref(),
        }
    }
    pub fn requests(&self) -> Option<&str> {
        match self {
            Self::Image(a) => a.requests.as_deref(),
            Self::Env(a) => a.requests.as_deref(),
            Self::Resources(a) => a.requests.as_deref(),
        }
    }
    pub fn args(&self) -> &[String] {
        match self {
            Self::Image(a) => &a.args,
            Self::Env(a) => &a.args,
            Self::Resources(a) => &a.args,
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
    args: Vec<String> = pos(o),
});
typed_args!(TaintArgs, "kubectl-oxide taint", CommonArgs, |o| {
    #[arg(long)]
    overwrite: bool = b(o, &["--overwrite"]),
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
typed_args!(ConfigCurrentContextArgs, "kubectl-oxide config current-context", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigGetContextsArgs, "kubectl-oxide config get-contexts", CommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigUseContextArgs, "kubectl-oxide config use-context", CommonArgs, |o| {
    #[arg(long)]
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
    #[arg(long = "certificate-authority")]
    certificate_authority: Option<String> = v(o, &["--certificate-authority"]),
    #[arg(long = "tls-server-name")]
    tls_server_name: Option<String> = v(o, &["--tls-server-name"]),
    #[arg(long = "proxy-url")]
    proxy_url: Option<String> = v(o, &["--proxy-url"]),
    #[arg(skip)]
    server_url: Option<String> = v(o, &["--server"]).or_else(|| o.server.clone()),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(ConfigSetCredentialsArgs, "kubectl-oxide config set-credentials", CommonArgs, |o| {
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
struct CtxNsParse {
    delete: Vec<String>,
    unset: bool,
    current: bool,
    args: Vec<String>,
    invalid_flag: Option<String>,
}
fn parse_ctx_ns(o: &GlobalOpts, namespace_mode: bool) -> CtxNsParse {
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
            "-d" | "--delete" if !namespace_mode => {
                out.delete.extend(iter.by_ref().cloned());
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

/// Chart value/registry flags shared by template/lint/show/
/// install/upgrade.
#[derive(Args, Debug, Clone, Default)]
pub struct HelmChartArgs {
    /// `-f/--values` files in CLI order (later files win).
    #[arg(long = "values")]
    pub values: Vec<String>,
    /// `--values` occurrences only; fallback when CLI order was
    /// not recorded (ordered_values empty).
    #[arg(skip)]
    pub values_flag: Vec<String>,
    #[arg(long = "set")]
    pub set: Vec<String>,
    #[arg(long = "set-string")]
    pub set_string: Vec<String>,
    #[arg(long = "set-literal")]
    pub set_literal: Vec<String>,
    #[arg(long = "set-json")]
    pub set_json: Vec<String>,
    #[arg(long = "set-file")]
    pub set_file: Vec<String>,
    #[arg(long)]
    pub version: Option<String>,
    #[arg(long)]
    pub username: Option<String>,
    #[arg(long)]
    pub password: Option<String>,
    #[arg(long = "kube-version")]
    pub kube_version: Option<String>,
    #[arg(long = "api-versions")]
    pub api_versions: Vec<String>,
    #[arg(long = "plain-http")]
    pub plain_http: bool,
}
impl HelmChartArgs {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        Self {
            values: o.ordered_values.clone(),
            values_flag: vs(o, "--values"),
            set: vs(o, "--set"),
            set_string: vs(o, "--set-string"),
            set_literal: vs(o, "--set-literal"),
            set_json: vs(o, "--set-json"),
            set_file: vs(o, "--set-file"),
            version: v(o, &["--version"]),
            username: v(o, &["--username"]),
            password: v(o, &["--password"]),
            kube_version: v(o, &["--kube-version"]),
            api_versions: vs(o, "--api-versions"),
            plain_http: b(o, &["--plain-http"]),
        }
    }
}

/// Like typed_args!, plus a flattened HelmChartArgs as `chart`.
macro_rules! helm_chart_args {
    ($name:ident, $cmd:literal, |$o:ident| {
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
            pub common: HelmCommonArgs,
            #[command(flatten)]
            pub chart: HelmChartArgs,
            $( $(#[$attr])* pub $field: $ty, )*
        }
        impl $name {
            pub fn from_opts($o: &GlobalOpts) -> Self {
                Self {
                    common: HelmCommonArgs::from($o),
                    chart: HelmChartArgs::from_opts($o),
                    $( $field: $init, )*
                }
            }
        }
    };
}

helm_chart_args!(HelmTemplateArgs, "helm-oxide template", |o| {
    #[arg(long = "generate-name")]
    generate_name: bool = b(o, &["--generate-name"]),
    #[arg(long = "skip-tests")]
    skip_tests: bool = b(o, &["--skip-tests"]),
    #[arg(long = "include-crds")]
    include_crds: bool = b(o, &["--include-crds"]),
    #[arg(short = 's', long = "show-only")]
    show_only: Vec<String> = vs(o, "--show-only"),
    #[arg(long = "output-dir")]
    output_dir: Option<String> = v(o, &["--output-dir"]),
    #[arg(skip)]
    release: Option<String> = { let a = pos_skip(o, 1); if a.len() > 1 { a.first().cloned() } else { None } },
    #[arg(skip)]
    chart_name: Option<String> = pos_skip(o, 1).last().cloned(),
    args: Vec<String> = pos_skip(o, 1),
});
helm_chart_args!(HelmLintArgs, "helm-oxide lint", |o| {
    args: Vec<String> = pos_skip(o, 1),
});
helm_chart_args!(HelmShowArgs, "helm-oxide show", |o| {
    args: Vec<String> = pos_skip(o, 1),
});
helm_chart_args!(HelmInstallArgs, "helm-oxide install", |o| {
    #[arg(long = "create-namespace")]
    create_namespace: bool = b(o, &["--create-namespace"]),
    #[arg(long = "generate-name")]
    generate_name: bool = b(o, &["--generate-name"]),
    #[arg(long)]
    replace: bool = b(o, &["--replace"]),
    #[arg(long)]
    wait: bool = b(o, &["--wait"]),
    #[arg(long)]
    atomic: bool = b(o, &["--atomic"]),
    #[arg(long = "include-crds")]
    include_crds: bool = b(o, &["--include-crds"]),
    #[arg(long)]
    timeout: Option<String> = v(o, &["--timeout"]),
    args: Vec<String> = pos_skip(o, 1),
});
helm_chart_args!(HelmUpgradeArgs, "helm-oxide upgrade", |o| {
    #[arg(long)]
    install: bool = b(o, &["--install"]),
    #[arg(long = "reuse-values")]
    reuse_values: bool = b(o, &["--reuse-values"]),
    #[arg(long = "create-namespace")]
    create_namespace: bool = b(o, &["--create-namespace"]),
    #[arg(long = "generate-name")]
    generate_name: bool = b(o, &["--generate-name"]),
    #[arg(long)]
    replace: bool = b(o, &["--replace"]),
    #[arg(long)]
    wait: bool = b(o, &["--wait"]),
    #[arg(long)]
    atomic: bool = b(o, &["--atomic"]),
    #[arg(long = "include-crds")]
    include_crds: bool = b(o, &["--include-crds"]),
    #[arg(long)]
    timeout: Option<String> = v(o, &["--timeout"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmUninstallArgs, "helm-oxide uninstall", HelmCommonArgs, |o| {
    #[arg(long = "keep-history")]
    keep_history: bool = b(o, &["--keep-history"]),
    #[arg(long = "no-hooks")]
    no_hooks: bool = b(o, &["--no-hooks"]),
    #[arg(long)]
    wait: bool = b(o, &["--wait"]),
    #[arg(long)]
    timeout: Option<String> = v(o, &["--timeout"]),
    #[arg(long)]
    cascade: Option<String> = v(o, &["--cascade"]),
    #[arg(long)]
    description: Option<String> = v(o, &["--description"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmListArgs, "helm-oxide list", HelmCommonArgs, |o| {
    #[arg(short = 'q', long)]
    short: bool = b(o, &["--short", "-q"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmHistoryArgs, "helm-oxide history", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmStatusArgs, "helm-oxide status", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmGetArgs, "helm-oxide get", HelmCommonArgs, |o| {
    /// manifest|values|notes|hooks|metadata|all (first positional).
    #[arg(skip)]
    what: Option<String> = pos_skip(o, 1).into_iter().next(),
    #[arg(long)]
    all: bool = b(o, &["--all"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmRollbackArgs, "helm-oxide rollback", HelmCommonArgs, |o| {
    #[arg(long = "no-hooks")]
    no_hooks: bool = b(o, &["--no-hooks"]),
    #[arg(long)]
    timeout: Option<String> = v(o, &["--timeout"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmPackageArgs, "helm-oxide package", HelmCommonArgs, |o| {
    #[arg(short, long)]
    destination: Option<String> = v(o, &["-d", "--destination"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmPullArgs, "helm-oxide pull", HelmCommonArgs, |o| {
    #[arg(long = "plain-http")]
    plain_http: bool = b(o, &["--plain-http"]),
    #[arg(long)]
    untar: bool = b(o, &["--untar"]),
    #[arg(long)]
    version: Option<String> = v(o, &["--version"]),
    #[arg(long)]
    username: Option<String> = v(o, &["--username"]),
    #[arg(long)]
    password: Option<String> = v(o, &["--password"]),
    #[arg(short, long)]
    destination: Option<String> = v(o, &["-d", "--destination"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmCreateArgs, "helm-oxide create", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmEnvArgs, "helm-oxide env", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmVersionArgs, "helm-oxide version", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmCompletionArgs, "helm-oxide completion", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmHelpArgs, "helm-oxide help", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmTestArgs, "helm-oxide test", HelmCommonArgs, |o| {
    #[arg(long)]
    timeout: Option<String> = v(o, &["--timeout"]),
    #[arg(long)]
    logs: bool = b(o, &["--logs"]),
    args: Vec<String> = pos_skip(o, 1),
});
// registry|plugin|verify: parsed, then rejected as unsupported.
typed_args!(HelmUnsupportedArgs, "helm-oxide registry", HelmCommonArgs, |o| {
    #[arg(skip)]
    subcommand: Option<String> = o.rest.first().cloned(),
    args: Vec<String> = pos_skip(o, 1),
});

// helm repo add|list|update|remove
typed_args!(HelmRepoAddArgs, "helm-oxide repo add", HelmCommonArgs, |o| {
    #[arg(long = "force-update")]
    force_update: bool = b(o, &["--force-update"]),
    #[arg(long = "plain-http")]
    plain_http: bool = b(o, &["--plain-http"]),
    #[arg(long)]
    username: Option<String> = v(o, &["--username"]),
    #[arg(long)]
    password: Option<String> = v(o, &["--password"]),
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(HelmRepoListArgs, "helm-oxide repo list", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(HelmRepoUpdateArgs, "helm-oxide repo update", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(HelmRepoRemoveArgs, "helm-oxide repo remove", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum HelmRepoCommand {
    Add(HelmRepoAddArgs),
    List(HelmRepoListArgs),
    Update(HelmRepoUpdateArgs),
    Remove(HelmRepoRemoveArgs),
}
impl HelmRepoCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.get(1).map(|s| s.as_str()) {
            Some("list") => Self::List(HelmRepoListArgs::from_opts(o)),
            Some("update") => Self::Update(HelmRepoUpdateArgs::from_opts(o)),
            Some("remove") => Self::Remove(HelmRepoRemoveArgs::from_opts(o)),
            _ => Self::Add(HelmRepoAddArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::Add(_) => "add",
            Self::List(_) => "list",
            Self::Update(_) => "update",
            Self::Remove(_) => "remove",
        }
    }
    pub fn args(&self) -> &[String] {
        match self {
            Self::Add(a) => &a.args,
            Self::List(a) => &a.args,
            Self::Update(a) => &a.args,
            Self::Remove(a) => &a.args,
        }
    }
    pub fn force_update(&self) -> bool {
        match self {
            Self::Add(a) => a.force_update,
            _ => false,
        }
    }
}

// helm search repo
typed_args!(HelmSearchRepoArgs, "helm-oxide search repo", HelmCommonArgs, |o| {
    #[arg(skip)]
    keyword: Option<String> = pos_skip(o, 2).into_iter().next(),
    args: Vec<String> = pos_skip(o, 2),
});

// helm dependency list|update|build
typed_args!(HelmDependencyListArgs, "helm-oxide dependency list", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(HelmDependencyUpdateArgs, "helm-oxide dependency update", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(HelmDependencyBuildArgs, "helm-oxide dependency build", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum HelmDependencyCommand {
    List(HelmDependencyListArgs),
    Update(HelmDependencyUpdateArgs),
    Build(HelmDependencyBuildArgs),
}
#[allow(dead_code)]
impl HelmDependencyCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.get(1).map(|s| s.as_str()) {
            Some("update") => Self::Update(HelmDependencyUpdateArgs::from_opts(o)),
            Some("build") => Self::Build(HelmDependencyBuildArgs::from_opts(o)),
            _ => Self::List(HelmDependencyListArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::List(_) => "list",
            Self::Update(_) => "update",
            Self::Build(_) => "build",
        }
    }
    pub fn args(&self) -> &[String] {
        match self {
            Self::List(a) => &a.args,
            Self::Update(a) => &a.args,
            Self::Build(a) => &a.args,
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum HelmCommand {
    Template(HelmTemplateArgs),
    Lint(HelmLintArgs),
    Show(HelmShowArgs),
    Install(HelmInstallArgs),
    Upgrade(HelmUpgradeArgs),
    Uninstall(HelmUninstallArgs),
    List(HelmListArgs),
    History(HelmHistoryArgs),
    Status(HelmStatusArgs),
    Get(HelmGetArgs),
    Rollback(HelmRollbackArgs),
    Repo(HelmRepoCommand),
    SearchRepo(HelmSearchRepoArgs),
    Package(HelmPackageArgs),
    Pull(HelmPullArgs),
    Create(HelmCreateArgs),
    Env(HelmEnvArgs),
    Dependency(HelmDependencyCommand),
    Test(HelmTestArgs),
    Version(HelmVersionArgs),
    Completion(HelmCompletionArgs),
    Help(HelmHelpArgs),
    Unsupported(HelmUnsupportedArgs),
}
impl HelmCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.first().map(|s| s.as_str()) {
            Some("lint") => Self::Lint(HelmLintArgs::from_opts(o)),
            Some("show") => Self::Show(HelmShowArgs::from_opts(o)),
            Some("install") => Self::Install(HelmInstallArgs::from_opts(o)),
            Some("upgrade") => Self::Upgrade(HelmUpgradeArgs::from_opts(o)),
            Some("uninstall") => Self::Uninstall(HelmUninstallArgs::from_opts(o)),
            Some("list" | "ls") => Self::List(HelmListArgs::from_opts(o)),
            Some("history") => Self::History(HelmHistoryArgs::from_opts(o)),
            Some("status") => Self::Status(HelmStatusArgs::from_opts(o)),
            Some("get") => Self::Get(HelmGetArgs::from_opts(o)),
            Some("rollback") => Self::Rollback(HelmRollbackArgs::from_opts(o)),
            Some("repo") => Self::Repo(HelmRepoCommand::from_opts(o)),
            Some("search") => Self::SearchRepo(HelmSearchRepoArgs::from_opts(o)),
            Some("package") => Self::Package(HelmPackageArgs::from_opts(o)),
            Some("pull") => Self::Pull(HelmPullArgs::from_opts(o)),
            Some("create") => Self::Create(HelmCreateArgs::from_opts(o)),
            Some("env") => Self::Env(HelmEnvArgs::from_opts(o)),
            Some("dependency" | "dependencies") => {
                Self::Dependency(HelmDependencyCommand::from_opts(o))
            }
            Some("test") => Self::Test(HelmTestArgs::from_opts(o)),
            Some("version") => Self::Version(HelmVersionArgs::from_opts(o)),
            Some("completion") => Self::Completion(HelmCompletionArgs::from_opts(o)),
            Some("help") => Self::Help(HelmHelpArgs::from_opts(o)),
            Some("registry" | "plugin" | "verify") => {
                Self::Unsupported(HelmUnsupportedArgs::from_opts(o))
            }
            _ => Self::Template(HelmTemplateArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::Template(_) => "template",
            Self::Lint(_) => "lint",
            Self::Show(_) => "show",
            Self::Install(_) => "install",
            Self::Upgrade(_) => "upgrade",
            Self::Uninstall(_) => "uninstall",
            Self::List(_) => "list",
            Self::History(_) => "history",
            Self::Status(_) => "status",
            Self::Get(_) => "get",
            Self::Rollback(_) => "rollback",
            Self::Repo(_) => "repo",
            Self::SearchRepo(_) => "search",
            Self::Package(_) => "package",
            Self::Pull(_) => "pull",
            Self::Create(_) => "create",
            Self::Env(_) => "env",
            Self::Dependency(_) => "dependency",
            Self::Test(_) => "test",
            Self::Version(_) => "version",
            Self::Completion(_) => "completion",
            Self::Help(_) => "help",
            Self::Unsupported(a) => match a.subcommand.as_deref() {
                Some("plugin") => "plugin",
                Some("verify") => "verify",
                _ => "registry",
            },
        }
    }
    /// Positionals after the subcommand, as cmd_helm computed them.
    pub fn args(&self) -> &[String] {
        match self {
            Self::Template(a) => &a.args,
            Self::Lint(a) => &a.args,
            Self::Show(a) => &a.args,
            Self::Install(a) => &a.args,
            Self::Upgrade(a) => &a.args,
            Self::Uninstall(a) => &a.args,
            Self::List(a) => &a.args,
            Self::History(a) => &a.args,
            Self::Status(a) => &a.args,
            Self::Get(a) => &a.args,
            Self::Rollback(a) => &a.args,
            Self::Repo(a) => a.args(),
            Self::SearchRepo(a) => &a.args,
            Self::Package(a) => &a.args,
            Self::Pull(a) => &a.args,
            Self::Create(a) => &a.args,
            Self::Env(a) => &a.args,
            Self::Dependency(a) => a.args(),
            Self::Test(a) => &a.args,
            Self::Version(a) => &a.args,
            Self::Completion(a) => &a.args,
            Self::Help(a) => &a.args,
            Self::Unsupported(a) => &a.args,
        }
    }
    /// Chart flags for template/lint/show/install/upgrade.
    pub fn chart(&self) -> Option<&HelmChartArgs> {
        match self {
            Self::Template(a) => Some(&a.chart),
            Self::Lint(a) => Some(&a.chart),
            Self::Show(a) => Some(&a.chart),
            Self::Install(a) => Some(&a.chart),
            Self::Upgrade(a) => Some(&a.chart),
            _ => None,
        }
    }
    pub fn kube_version(&self) -> Option<&str> {
        self.chart().and_then(|c| c.kube_version.as_deref())
    }
    pub fn api_versions(&self) -> Vec<String> {
        self.chart()
            .map(|c| c.api_versions.clone())
            .unwrap_or_default()
    }
    /// OCI chart reference options (version/plain-http/auth), from
    /// whichever subcommand accepted them.
    pub fn oci_version(&self) -> Option<String> {
        match self {
            Self::Pull(a) => a.version.clone(),
            _ => self.chart().and_then(|c| c.version.clone()),
        }
    }
    pub fn oci_plain_http(&self) -> bool {
        match self {
            Self::Pull(a) => a.plain_http,
            _ => self.chart().is_some_and(|c| c.plain_http),
        }
    }
    pub fn oci_username(&self) -> Option<String> {
        match self {
            Self::Pull(a) => a.username.clone(),
            _ => self.chart().and_then(|c| c.username.clone()),
        }
    }
    pub fn oci_password(&self) -> Option<String> {
        match self {
            Self::Pull(a) => a.password.clone(),
            _ => self.chart().and_then(|c| c.password.clone()),
        }
    }
    pub fn timeout(&self) -> Option<&str> {
        match self {
            Self::Install(a) => a.timeout.as_deref(),
            Self::Upgrade(a) => a.timeout.as_deref(),
            Self::Uninstall(a) => a.timeout.as_deref(),
            Self::Rollback(a) => a.timeout.as_deref(),
            Self::Test(a) => a.timeout.as_deref(),
            _ => None,
        }
    }
    pub fn test_logs(&self) -> bool {
        matches!(self, Self::Test(a) if a.logs)
    }
    pub fn skip_tests(&self) -> bool {
        matches!(self, Self::Template(a) if a.skip_tests)
    }
    pub fn include_crds(&self) -> bool {
        match self {
            Self::Template(a) => a.include_crds,
            Self::Install(a) => a.include_crds,
            Self::Upgrade(a) => a.include_crds,
            _ => false,
        }
    }
    pub fn show_only(&self) -> Vec<String> {
        match self {
            Self::Template(a) => a.show_only.clone(),
            _ => Vec::new(),
        }
    }
    pub fn output_dir(&self) -> Option<String> {
        match self {
            Self::Template(a) => a.output_dir.clone(),
            _ => None,
        }
    }
    pub fn generate_name(&self) -> bool {
        match self {
            Self::Install(a) => a.generate_name,
            Self::Upgrade(a) => a.generate_name,
            Self::Template(a) => a.generate_name,
            _ => false,
        }
    }
    pub fn reuse_values(&self) -> bool {
        matches!(self, Self::Upgrade(a) if a.reuse_values)
    }
    pub fn replace(&self) -> bool {
        match self {
            Self::Install(a) => a.replace,
            Self::Upgrade(a) => a.replace,
            _ => false,
        }
    }
    pub fn install_flag(&self) -> bool {
        matches!(self, Self::Upgrade(a) if a.install)
    }
    pub fn create_namespace(&self) -> bool {
        match self {
            Self::Install(a) => a.create_namespace,
            Self::Upgrade(a) => a.create_namespace,
            _ => false,
        }
    }
    pub fn atomic(&self) -> bool {
        match self {
            Self::Install(a) => a.atomic,
            Self::Upgrade(a) => a.atomic,
            _ => false,
        }
    }
    pub fn wait(&self) -> bool {
        match self {
            Self::Install(a) => a.wait,
            Self::Upgrade(a) => a.wait,
            Self::Uninstall(a) => a.wait,
            _ => false,
        }
    }
    pub fn keep_history(&self) -> bool {
        matches!(self, Self::Uninstall(a) if a.keep_history)
    }
    pub fn short(&self) -> bool {
        matches!(self, Self::List(a) if a.short)
    }
    pub fn all(&self) -> bool {
        matches!(self, Self::Get(a) if a.all)
    }
    pub fn destination(&self) -> Option<String> {
        match self {
            Self::Package(a) => a.destination.clone(),
            Self::Pull(a) => a.destination.clone(),
            _ => None,
        }
    }
    pub fn untar(&self) -> bool {
        matches!(self, Self::Pull(a) if a.untar)
    }
    pub fn force_update(&self) -> bool {
        match self {
            Self::Repo(r) => r.force_update(),
            _ => false,
        }
    }
    pub fn no_hooks(&self) -> bool {
        match self {
            Self::Uninstall(a) => a.no_hooks,
            Self::Rollback(a) => a.no_hooks,
            _ => false,
        }
    }
}

// ---- krew ----

// krew index list|add|remove
typed_args!(KrewIndexListArgs, "krew-oxide index list", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(KrewIndexAddArgs, "krew-oxide index add", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(KrewIndexRemoveArgs, "krew-oxide index remove", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum KrewIndexCommand {
    List(KrewIndexListArgs),
    Add(KrewIndexAddArgs),
    Remove(KrewIndexRemoveArgs),
}
#[allow(dead_code)]
impl KrewIndexCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.get(1).map(|s| s.as_str()) {
            Some("add") => Self::Add(KrewIndexAddArgs::from_opts(o)),
            Some("remove") => Self::Remove(KrewIndexRemoveArgs::from_opts(o)),
            _ => Self::List(KrewIndexListArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::List(_) => "list",
            Self::Add(_) => "add",
            Self::Remove(_) => "remove",
        }
    }
    pub fn args(&self) -> &[String] {
        match self {
            Self::List(a) => &a.args,
            Self::Add(a) => &a.args,
            Self::Remove(a) => &a.args,
        }
    }
}

typed_args!(KrewUpdateArgs, "krew-oxide update", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewSearchArgs, "krew-oxide search", NoCommonArgs, |o| {
    #[arg(skip)]
    keyword: Option<String> = pos_skip(o, 1).into_iter().next(),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewInfoArgs, "krew-oxide info", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewListArgs, "krew-oxide list", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewInstallArgs, "krew-oxide install", NoCommonArgs, |o| {
    plugins: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewUninstallArgs, "krew-oxide uninstall", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewUpgradeArgs, "krew-oxide upgrade", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewVersionArgs, "krew-oxide version", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(KrewHelpArgs, "krew-oxide help", NoCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum KrewCommand {
    Index(KrewIndexCommand),
    Update(KrewUpdateArgs),
    Search(KrewSearchArgs),
    Info(KrewInfoArgs),
    List(KrewListArgs),
    Install(KrewInstallArgs),
    Uninstall(KrewUninstallArgs),
    Upgrade(KrewUpgradeArgs),
    Version(KrewVersionArgs),
    Help(KrewHelpArgs),
}
#[allow(dead_code)]
impl KrewCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.first().map(|s| s.as_str()) {
            Some("index") => Self::Index(KrewIndexCommand::from_opts(o)),
            Some("update") => Self::Update(KrewUpdateArgs::from_opts(o)),
            Some("search") => Self::Search(KrewSearchArgs::from_opts(o)),
            Some("info") => Self::Info(KrewInfoArgs::from_opts(o)),
            Some("list") => Self::List(KrewListArgs::from_opts(o)),
            Some("uninstall") => Self::Uninstall(KrewUninstallArgs::from_opts(o)),
            Some("upgrade") => Self::Upgrade(KrewUpgradeArgs::from_opts(o)),
            Some("version") => Self::Version(KrewVersionArgs::from_opts(o)),
            Some("help") => Self::Help(KrewHelpArgs::from_opts(o)),
            _ => Self::Install(KrewInstallArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::Index(_) => "index",
            Self::Update(_) => "update",
            Self::Search(_) => "search",
            Self::Info(_) => "info",
            Self::List(_) => "list",
            Self::Install(_) => "install",
            Self::Uninstall(_) => "uninstall",
            Self::Upgrade(_) => "upgrade",
            Self::Version(_) => "version",
            Self::Help(_) => "help",
        }
    }
    pub fn args(&self) -> &[String] {
        match self {
            Self::Index(a) => a.args(),
            Self::Update(a) => &a.args,
            Self::Search(a) => &a.args,
            Self::Info(a) => &a.args,
            Self::List(a) => &a.args,
            Self::Install(a) => &a.plugins,
            Self::Uninstall(a) => &a.args,
            Self::Upgrade(a) => &a.args,
            Self::Version(a) => &a.args,
            Self::Help(a) => &a.args,
        }
    }
}

// ---- top-level typed command ----

/// The typed form of a parsed command. `Unknown` is a kubectl
/// plugin (or no command): its flags belong to the plugin.
// One per invocation, parsed once: boxing every variant for size
// would add indirection at every dispatch site for no gain.
#[allow(dead_code, clippy::large_enum_variant)]
#[derive(Debug, Clone, Default)]
pub enum TypedCommand {
    #[default]
    Unknown,
    Get(GetArgs),
    Describe(DescribeArgs),
    Create(CreateArgs),
    Apply(ApplyArgs),
    Delete(DeleteArgs),
    Edit(EditArgs),
    Patch(PatchArgs),
    Replace(ReplaceArgs),
    Scale(ScaleArgs),
    Rollout(RolloutCommand),
    Set(SetCommand),
    Expose(ExposeArgs),
    Run(RunArgs),
    Autoscale(AutoscaleArgs),
    Wait(WaitArgs),
    Diff(DiffArgs),
    Label(LabelArgs),
    Annotate(AnnotateArgs),
    Logs(LogsArgs),
    Exec(ExecArgs),
    Attach(AttachArgs),
    PortForward(PortForwardArgs),
    Cp(CpArgs),
    Stern(SternArgs),
    Tree(TreeArgs),
    Capacity(CapacityArgs),
    Ctx(CtxArgs),
    Ns(NsArgs),
    Popeye(PopeyeArgs),
    Conform(ConformArgs),
    Kubecm(KubecmCommand),
    Debug(DebugArgs),
    Proxy(ProxyArgs),
    Top(TopArgs),
    Events(EventsArgs),
    Explain(ExplainArgs),
    ApiResources(ApiResourcesArgs),
    ApiVersions(ApiVersionsArgs),
    ClusterInfo(ClusterInfoArgs),
    Version(VersionArgs),
    Auth(AuthCommand),
    Cordon(CordonArgs),
    Uncordon(UncordonArgs),
    Drain(DrainArgs),
    Taint(TaintArgs),
    Certificate(CertificateCommand),
    Config(ConfigCommand),
    Completion(CompletionArgs),
    Kustomize(KustomizeArgs),
    Helm(HelmCommand),
    Krew(KrewCommand),
    Plugin(PluginArgs),
}

impl TypedCommand {
    /// Build from a validated parse. Called by `parse_args_for`
    /// after flag-spec validation, so subcommands are known-good;
    /// unknown commands stay `Unknown` for plugin forwarding.
    pub fn from_command(command: &str, o: &GlobalOpts) -> Self {
        match command {
            "get" => Self::Get(GetArgs::from_opts(o)),
            "describe" => Self::Describe(DescribeArgs::from_opts(o)),
            "create" => Self::Create(CreateArgs::from_opts(o)),
            "apply" => Self::Apply(ApplyArgs::from_opts(o)),
            "delete" => Self::Delete(DeleteArgs::from_opts(o)),
            "edit" => Self::Edit(EditArgs::from_opts(o)),
            "patch" => Self::Patch(PatchArgs::from_opts(o)),
            "replace" => Self::Replace(ReplaceArgs::from_opts(o)),
            "scale" => Self::Scale(ScaleArgs::from_opts(o)),
            "rollout" => Self::Rollout(RolloutCommand::from_opts(o)),
            "set" => Self::Set(SetCommand::from_opts(o)),
            "expose" => Self::Expose(ExposeArgs::from_opts(o)),
            "run" => Self::Run(RunArgs::from_opts(o)),
            "autoscale" => Self::Autoscale(AutoscaleArgs::from_opts(o)),
            "wait" => Self::Wait(WaitArgs::from_opts(o)),
            "diff" => Self::Diff(DiffArgs::from_opts(o)),
            "label" => Self::Label(LabelArgs::from_opts(o)),
            "annotate" => Self::Annotate(AnnotateArgs::from_opts(o)),
            "logs" => Self::Logs(LogsArgs::from_opts(o)),
            "exec" => Self::Exec(ExecArgs::from_opts(o)),
            "attach" => Self::Attach(AttachArgs::from_opts(o)),
            "port-forward" => Self::PortForward(PortForwardArgs::from_opts(o)),
            "cp" => Self::Cp(CpArgs::from_opts(o)),
            "stern" => Self::Stern(SternArgs::from_opts(o)),
            "tree" => Self::Tree(TreeArgs::from_opts(o)),
            "capacity" => Self::Capacity(CapacityArgs::from_opts(o)),
            "ctx" => Self::Ctx(CtxArgs::from_opts(o)),
            "ns" => Self::Ns(NsArgs::from_opts(o)),
            "popeye" => Self::Popeye(PopeyeArgs::from_opts(o)),
            "conform" | "validate" => Self::Conform(ConformArgs::from_opts(o)),
            "kubecm" => Self::Kubecm(KubecmCommand::from_opts(o)),
            "debug" => Self::Debug(DebugArgs::from_opts(o)),
            "proxy" => Self::Proxy(ProxyArgs::from_opts(o)),
            "top" => Self::Top(TopArgs::from_opts(o)),
            "events" => Self::Events(EventsArgs::from_opts(o)),
            "explain" => Self::Explain(ExplainArgs::from_opts(o)),
            "api-resources" => Self::ApiResources(ApiResourcesArgs::from_opts(o)),
            "api-versions" => Self::ApiVersions(ApiVersionsArgs::from_opts(o)),
            "cluster-info" => Self::ClusterInfo(ClusterInfoArgs::from_opts(o)),
            "version" => Self::Version(VersionArgs::from_opts(o)),
            "auth" => Self::Auth(AuthCommand::from_opts(o)),
            "cordon" => Self::Cordon(CordonArgs::from_opts(o)),
            "uncordon" => Self::Uncordon(UncordonArgs::from_opts(o)),
            "drain" => Self::Drain(DrainArgs::from_opts(o)),
            "taint" => Self::Taint(TaintArgs::from_opts(o)),
            "certificate" => Self::Certificate(CertificateCommand::from_opts(o)),
            "config" => Self::Config(ConfigCommand::from_opts(o)),
            "completion" => Self::Completion(CompletionArgs::from_opts(o)),
            "kustomize" => Self::Kustomize(KustomizeArgs::from_opts(o)),
            "helm" => Self::Helm(HelmCommand::from_opts(o)),
            "krew" => Self::Krew(KrewCommand::from_opts(o)),
            "plugin" => Self::Plugin(PluginArgs::from_opts(o)),
            _ => Self::Unknown,
        }
    }

    pub fn command_name(&self) -> &'static str {
        match self {
            Self::Unknown => "",
            Self::Get(_) => "get",
            Self::Describe(_) => "describe",
            Self::Create(_) => "create",
            Self::Apply(_) => "apply",
            Self::Delete(_) => "delete",
            Self::Edit(_) => "edit",
            Self::Patch(_) => "patch",
            Self::Replace(_) => "replace",
            Self::Scale(_) => "scale",
            Self::Rollout(_) => "rollout",
            Self::Set(_) => "set",
            Self::Expose(_) => "expose",
            Self::Run(_) => "run",
            Self::Autoscale(_) => "autoscale",
            Self::Wait(_) => "wait",
            Self::Diff(_) => "diff",
            Self::Label(_) => "label",
            Self::Annotate(_) => "annotate",
            Self::Logs(_) => "logs",
            Self::Exec(_) => "exec",
            Self::Attach(_) => "attach",
            Self::PortForward(_) => "port-forward",
            Self::Cp(_) => "cp",
            Self::Stern(_) => "stern",
            Self::Tree(_) => "tree",
            Self::Capacity(_) => "capacity",
            Self::Ctx(_) => "ctx",
            Self::Ns(_) => "ns",
            Self::Popeye(_) => "popeye",
            Self::Conform(_) => "conform",
            Self::Kubecm(_) => "kubecm",
            Self::Debug(_) => "debug",
            Self::Proxy(_) => "proxy",
            Self::Top(_) => "top",
            Self::Events(_) => "events",
            Self::Explain(_) => "explain",
            Self::ApiResources(_) => "api-resources",
            Self::ApiVersions(_) => "api-versions",
            Self::ClusterInfo(_) => "cluster-info",
            Self::Version(_) => "version",
            Self::Auth(_) => "auth",
            Self::Cordon(_) => "cordon",
            Self::Uncordon(_) => "uncordon",
            Self::Drain(_) => "drain",
            Self::Taint(_) => "taint",
            Self::Certificate(_) => "certificate",
            Self::Config(_) => "config",
            Self::Completion(_) => "completion",
            Self::Kustomize(_) => "kustomize",
            Self::Helm(_) => "helm",
            Self::Krew(_) => "krew",
            Self::Plugin(_) => "plugin",
        }
    }

    /// `--timeout` for the commands that accept one (shared
    /// parse_timeout_flag helper); None elsewhere.
    pub fn timeout(&self) -> Option<&str> {
        match self {
            Self::Wait(a) => a.timeout.as_deref(),
            Self::Delete(a) => a.timeout.as_deref(),
            Self::Drain(a) => a.timeout.as_deref(),
            Self::Rollout(a) => a.timeout(),
            Self::Helm(a) => a.timeout(),
            _ => None,
        }
    }

    /// `-R/--recursive` (apply/get/describe/delete -f DIR;
    /// shared load_manifests helper).
    pub fn recursive(&self) -> bool {
        match self {
            Self::Apply(a) => a.recursive,
            Self::Get(a) => a.recursive,
            Self::Describe(a) => a.recursive,
            Self::Delete(a) => a.recursive,
            Self::Explain(a) => a.recursive,
            _ => false,
        }
    }

    /// `-k/--kustomize DIR` for the filename-options commands
    /// (get/describe/delete/apply); None elsewhere.
    pub fn kustomize_dir(&self) -> Option<&str> {
        match self {
            Self::Get(a) => a.kustomize.as_deref(),
            Self::Describe(a) => a.kustomize.as_deref(),
            Self::Delete(a) => a.kustomize.as_deref(),
            Self::Apply(a) => a.kustomize.as_deref(),
            _ => None,
        }
    }

    pub fn helm(&self) -> &HelmCommand {
        match self {
            Self::Helm(h) => h,
            other => panic!(
                "typed args mismatch: expected helm, got {}",
                other.command_name()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(cmd: &str, args: &[&str]) -> GlobalOpts {
        parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn typed_get_delete_logs() {
        let o = parse("get", &["pods", "-A", "-l", "app=x", "--ignore-not-found"]);
        let TypedCommand::Get(g) = &o.typed else {
            panic!("{:?}", o.typed)
        };
        assert!(g.common.all_namespaces && g.common.ignore_not_found);
        assert_eq!(g.common.selector.as_deref(), Some("app=x"));
        assert_eq!(g.resources, ["pods"]);

        let o = parse(
            "delete",
            &["pod", "x", "--dry-run=client", "--all", "--force"],
        );
        let TypedCommand::Delete(d) = &o.typed else {
            panic!()
        };
        assert_eq!(d.common.dry_run.as_deref(), Some("client"));
        assert!(d.all && d.force);
        assert_eq!(d.resources, ["pod", "x"]);

        let o = parse("logs", &["mypod", "-c", "main", "--tail=50", "-f", "-p"]);
        let TypedCommand::Logs(l) = &o.typed else {
            panic!()
        };
        assert_eq!(l.pod.as_deref(), Some("mypod"));
        assert_eq!(l.tail.as_deref(), Some("50"));
        assert!(l.follow && l.previous);
        assert_eq!(l.container.as_deref(), Some("main"));

        // Bool last-wins semantics preserved from opts.has().
        let o = parse("logs", &["p", "--all-containers", "--all-containers=false"]);
        let TypedCommand::Logs(l) = &o.typed else {
            panic!()
        };
        assert!(!l.all_containers);
    }

    #[test]
    fn typed_every_kubectl_command() {
        // Every dispatch command populates its typed variant.
        for (cmd, args) in [
            ("get", &["pods"][..]),
            ("describe", &["pod", "x"][..]),
            ("create", &["namespace", "x"][..]),
            ("apply", &["-f", "x.yaml"][..]),
            ("delete", &["pod", "x"][..]),
            ("edit", &["pod", "x"][..]),
            ("patch", &["pod", "x", "-p", "{}"][..]),
            ("replace", &["-f", "x.yaml"][..]),
            ("scale", &["deploy", "x", "--replicas=3"][..]),
            ("rollout", &["status", "deploy/x"][..]),
            ("set", &["image", "deploy/x", "app=nginx"][..]),
            ("expose", &["deploy", "x", "--port=80"][..]),
            ("run", &["x", "--image=nginx"][..]),
            ("autoscale", &["deploy", "x", "--max=5"][..]),
            ("wait", &["pod", "x", "--for=condition=Ready"][..]),
            ("diff", &["-f", "x.yaml"][..]),
            ("label", &["pod", "x", "a=b"][..]),
            ("annotate", &["pod", "x", "a=b"][..]),
            ("logs", &["x"][..]),
            ("exec", &["x", "--", "ls"][..]),
            ("attach", &["x"][..]),
            ("port-forward", &["pod/x", "8080:80"][..]),
            ("cp", &["x:/a", "/b"][..]),
            ("stern", &["app"][..]),
            ("tree", &["deploy", "x"][..]),
            ("capacity", &[][..]),
            ("ctx", &[][..]),
            ("ns", &[][..]),
            ("popeye", &[][..]),
            ("conform", &["x.yaml"][..]),
            ("validate", &["x.yaml"][..]),
            ("kubecm", &["merge", "a.yaml"][..]),
            ("debug", &["x"][..]),
            ("proxy", &[][..]),
            ("top", &["pods"][..]),
            ("events", &[][..]),
            ("explain", &["pod"][..]),
            ("api-resources", &[][..]),
            ("api-versions", &[][..]),
            ("cluster-info", &[][..]),
            ("version", &["--client"][..]),
            ("auth", &["can-i", "get", "pods"][..]),
            ("cordon", &["node1"][..]),
            ("uncordon", &["node1"][..]),
            ("drain", &["node1"][..]),
            ("taint", &["node1", "k=v:NoSchedule"][..]),
            ("certificate", &["approve", "csr1"][..]),
            ("config", &["view"][..]),
            ("completion", &["bash"][..]),
            ("kustomize", &["."][..]),
            ("helm", &["list"][..]),
            ("krew", &["list"][..]),
            ("plugin", &["list"][..]),
        ] {
            let o = parse(cmd, args);
            assert_ne!(o.typed.command_name(), "", "{cmd}");
            assert!(
                o.typed.command_name() == cmd
                    || (cmd == "validate" && o.typed.command_name() == "conform"),
                "{cmd} -> {}",
                o.typed.command_name()
            );
        }
        // Unknown command: plugin forwarding, no typed struct.
        let o = parse("someplugin", &["--whatever", "x"]);
        assert!(matches!(o.typed, TypedCommand::Unknown));
    }

    #[test]
    fn typed_subcommands_and_fields() {
        let o = parse(
            "rollout",
            &["undo", "deploy/x", "--to-revision=2", "--timeout=1m"],
        );
        let TypedCommand::Rollout(r) = &o.typed else {
            panic!()
        };
        assert_eq!(r.subcommand(), "undo");
        assert_eq!(o.typed.timeout(), Some("1m"));
        assert_eq!(r.args(), ["deploy/x"]);

        let o = parse("set", &["resources", "deploy/x", "--limits=cpu=1"]);
        let TypedCommand::Set(s) = &o.typed else {
            panic!()
        };
        assert_eq!(s.subcommand(), "resources");
        assert_eq!(s.limits(), Some("cpu=1"));

        let o = parse("auth", &["can-i", "--list"]);
        let TypedCommand::Auth(AuthCommand::CanI(a)) = &o.typed else {
            panic!()
        };
        assert!(a.list);

        let o = parse(
            "config",
            &["set-cluster", "c1", "--server=https://x", "--embed-certs"],
        );
        let TypedCommand::Config(ConfigCommand::SetCluster(c)) = &o.typed else {
            panic!()
        };
        assert_eq!(c.server_url.as_deref(), Some("https://x"));
        assert!(c.embed_certs);
        assert_eq!(c.args, ["c1"]);

        let o = parse("exec", &["pod", "-it", "-c", "main", "--", "ls", "-la"]);
        let TypedCommand::Exec(e) = &o.typed else {
            panic!()
        };
        assert!(e.stdin && e.tty);
        assert_eq!(e.command_args, ["ls", "-la"]);

        let o = parse("stern", &["app", "-ft", "--tail=5", "--include=x"]);
        let TypedCommand::Stern(s) = &o.typed else {
            panic!()
        };
        assert!(s.timestamps && s.follow);
        assert_eq!(s.include, ["x"]);

        let o = parse("ctx", &["-d", "old1", "old2"]);
        let TypedCommand::Ctx(c) = &o.typed else {
            panic!()
        };
        assert_eq!(c.delete, ["old1", "old2"]);
        let o = parse("ctx", &["--unset=false"]);
        let TypedCommand::Ctx(c) = &o.typed else {
            panic!()
        };
        assert_eq!(c.invalid_flag.as_deref(), Some("--unset=false"));

        // -k and -f together is a usage error; parse separately.
        let o = parse("apply", &["-R", "--server-side", "-k", "dir"]);
        let TypedCommand::Apply(a) = &o.typed else {
            panic!()
        };
        assert!(a.recursive && a.server_side);
        assert_eq!(a.kustomize.as_deref(), Some("dir"));
        assert!(o.typed.recursive());

        let o = parse("api-resources", &["--cached=false"]);
        let TypedCommand::ApiResources(a) = &o.typed else {
            panic!()
        };
        assert!(!a.cached);
    }

    #[test]
    fn typed_helm_and_krew() {
        let o = parse(
            "helm",
            &[
                "template",
                "rel",
                "./chart",
                "--set",
                "a=1",
                "-s",
                "templates/a.yaml",
                "--skip-tests",
            ],
        );
        let TypedCommand::Helm(HelmCommand::Template(t)) = &o.typed else {
            panic!("{:?}", o.typed)
        };
        assert_eq!(t.release.as_deref(), Some("rel"));
        assert_eq!(t.chart_name.as_deref(), Some("./chart"));
        assert_eq!(t.chart.set, ["a=1"]);
        assert_eq!(t.show_only, ["templates/a.yaml"]);
        assert!(t.skip_tests);

        let o = parse(
            "helm",
            &[
                "install",
                "rel",
                "./chart",
                "--wait",
                "--timeout=60s",
                "-f",
                "v.yaml",
            ],
        );
        let TypedCommand::Helm(h) = &o.typed else {
            panic!()
        };
        assert_eq!(h.subcommand(), "install");
        assert_eq!(h.timeout(), Some("60s"));
        assert_eq!(h.chart().unwrap().values, ["v.yaml"]);

        let o = parse(
            "helm",
            &["repo", "add", "stable", "https://x", "--force-update"],
        );
        let TypedCommand::Helm(HelmCommand::Repo(r)) = &o.typed else {
            panic!()
        };
        assert_eq!(r.subcommand(), "add");
        assert!(r.force_update());
        assert_eq!(r.args(), ["stable", "https://x"]);

        for sub in [
            "lint",
            "show",
            "upgrade",
            "uninstall",
            "list",
            "history",
            "status",
            "rollback",
            "package",
            "pull",
            "create",
            "env",
            "test",
            "version",
            "completion",
        ] {
            let args: &[&str] = match sub {
                "show" => &["show", "chart", "./c"],
                "upgrade" => &["upgrade", "rel", "./c"],
                "lint" | "package" | "pull" | "create" => &[sub, "./c"],
                "uninstall" | "history" | "status" | "rollback" | "test" => &[sub, "rel"],
                _ => &[sub],
            };
            let o = parse("helm", args);
            assert_eq!(o.typed.helm().subcommand(), sub, "{sub}");
        }
        let o = parse("helm", &["get", "values", "rel", "--all"]);
        let TypedCommand::Helm(HelmCommand::Get(g)) = &o.typed else {
            panic!()
        };
        assert!(g.all && g.what.as_deref() == Some("values"));
        let o = parse("helm", &["search", "repo", "nginx"]);
        assert_eq!(o.typed.helm().subcommand(), "search");
        let o = parse("helm", &["dependency", "list", "./c"]);
        assert_eq!(o.typed.helm().subcommand(), "dependency");
        let o = parse("helm", &["registry", "login"]);
        assert_eq!(o.typed.helm().subcommand(), "registry");

        let o = parse("krew", &["install", "tree", "ns"]);
        let TypedCommand::Krew(KrewCommand::Install(k)) = &o.typed else {
            panic!()
        };
        assert_eq!(k.plugins, ["tree", "ns"]);
        let o = parse("krew", &["index", "add", "mine", "https://x"]);
        let TypedCommand::Krew(KrewCommand::Index(i)) = &o.typed else {
            panic!()
        };
        assert_eq!(i.subcommand(), "add");
        assert_eq!(i.args(), ["mine", "https://x"]);
        for sub in [
            "update",
            "search",
            "info",
            "list",
            "uninstall",
            "upgrade",
            "version",
        ] {
            let o = parse("krew", &[sub]);
            let TypedCommand::Krew(k) = &o.typed else {
                panic!()
            };
            assert_eq!(k.subcommand(), sub);
        }
    }

    #[test]
    fn typed_clap_parse() {
        // Clap derive actually parses argv for these structs, and
        // rejects unknown flags (no duplicate-short panics).
        let g = GetArgs::try_parse_from(["get", "pods", "-A", "-l", "app=x"]).unwrap();
        assert!(g.common.all_namespaces);
        assert_eq!(g.resources, ["pods"]);
        assert!(GetArgs::try_parse_from(["get", "--bogus"]).is_err());
        let l = LogsArgs::try_parse_from(["logs", "pod", "-c", "main", "--follow"]).unwrap();
        assert!(l.follow);
        let e = ExecArgs::try_parse_from(["exec", "pod", "-it", "--", "ls"]).unwrap();
        assert!(e.stdin && e.tty);
        assert_eq!(e.command_args, ["ls"]);
        let a = ApplyArgs::try_parse_from(["apply", "-R", "--server-side", "-k", "dir"]).unwrap();
        assert!(a.recursive && a.server_side);
        let s = SternArgs::try_parse_from(["stern", "app", "-t", "--no-follow"]).unwrap();
        assert!(s.timestamps && s.no_follow);
        let t = HelmTemplateArgs::try_parse_from([
            "template",
            "rel",
            "chart",
            "--set",
            "a=1",
            "-s",
            "templates/a.yaml",
        ])
        .unwrap();
        assert_eq!(t.chart.set, ["a=1"]);
        assert_eq!(t.show_only, ["templates/a.yaml"]);
        let i = HelmInstallArgs::try_parse_from(["install", "rel", "chart", "--wait"]).unwrap();
        assert!(i.wait);
        let k = KrewInstallArgs::try_parse_from(["install", "tree"]).unwrap();
        assert_eq!(k.plugins, ["tree"]);
        assert!(HelmListArgs::try_parse_from(["list", "-q"]).unwrap().short);
        assert!(CtxArgs::try_parse_from(["ctx", "-c"]).unwrap().current);
        assert!(
            ConfigViewArgs::try_parse_from(["view", "--minify"])
                .unwrap()
                .minify
        );
    }
    #[test]
    fn typed_clap_parse_all_structs() {
        // Every typed struct is a valid clap Parser (no duplicate
        // short/long flags) and parses empty argv.
        macro_rules! parses {
            ($($t:ty),* $(,)?) => {{
                $(assert!(
                    <$t>::try_parse_from(["x"]).is_ok(),
                    "{}",
                    stringify!($t)
                );)*
            }};
        }
        parses!(
            AnnotateArgs,
            ApiResourcesArgs,
            ApiVersionsArgs,
            ApplyArgs,
            AttachArgs,
            AuthCanIArgs,
            AuthWhoamiArgs,
            AutoscaleArgs,
            CapacityArgs,
            CertificateApproveArgs,
            CertificateDenyArgs,
            ClusterInfoArgs,
            CompletionArgs,
            ConfigCurrentContextArgs,
            ConfigDeleteContextArgs,
            ConfigGetContextsArgs,
            ConfigRenameContextArgs,
            ConfigSetClusterArgs,
            ConfigSetContextArgs,
            ConfigSetCredentialsArgs,
            ConfigUnsetArgs,
            ConfigUseContextArgs,
            ConfigViewArgs,
            ConformArgs,
            CordonArgs,
            CpArgs,
            CreateArgs,
            CtxArgs,
            DebugArgs,
            DeleteArgs,
            DescribeArgs,
            DiffArgs,
            DrainArgs,
            EditArgs,
            EventsArgs,
            ExecArgs,
            ExplainArgs,
            ExposeArgs,
            GetArgs,
            HelmCompletionArgs,
            HelmCreateArgs,
            HelmDependencyBuildArgs,
            HelmDependencyListArgs,
            HelmDependencyUpdateArgs,
            HelmEnvArgs,
            HelmGetArgs,
            HelmHelpArgs,
            HelmHistoryArgs,
            HelmInstallArgs,
            HelmLintArgs,
            HelmListArgs,
            HelmPackageArgs,
            HelmPullArgs,
            HelmRepoAddArgs,
            HelmRepoListArgs,
            HelmRepoRemoveArgs,
            HelmRepoUpdateArgs,
            HelmRollbackArgs,
            HelmSearchRepoArgs,
            HelmShowArgs,
            HelmStatusArgs,
            HelmTemplateArgs,
            HelmTestArgs,
            HelmUninstallArgs,
            HelmUnsupportedArgs,
            HelmUpgradeArgs,
            HelmVersionArgs,
            KrewHelpArgs,
            KrewIndexAddArgs,
            KrewIndexListArgs,
            KrewIndexRemoveArgs,
            KrewInfoArgs,
            KrewInstallArgs,
            KrewListArgs,
            KrewSearchArgs,
            KrewUninstallArgs,
            KrewUpdateArgs,
            KrewUpgradeArgs,
            KrewVersionArgs,
            KubecmMergeArgs,
            KustomizeArgs,
            LabelArgs,
            LogsArgs,
            NsArgs,
            PatchArgs,
            PluginArgs,
            PopeyeArgs,
            PortForwardArgs,
            ProxyArgs,
            ReplaceArgs,
            RolloutHistoryArgs,
            RolloutPauseArgs,
            RolloutRestartArgs,
            RolloutResumeArgs,
            RolloutStatusArgs,
            RolloutUndoArgs,
            RunArgs,
            ScaleArgs,
            SetEnvArgs,
            SetImageArgs,
            SetResourcesArgs,
            SternArgs,
            TaintArgs,
            TopArgs,
            TreeArgs,
            UncordonArgs,
            VersionArgs,
            WaitArgs
        );
    }
}
