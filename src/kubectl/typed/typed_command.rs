use super::*;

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
    Kuberc,
    Completion(CompletionArgs),
    Kustomize(KustomizeArgs),
    Helm(HelmCommand),
    Krew(KrewCommand),
    Plugin(PluginArgs),
}

impl TypedCommand {
    /// Build from a validated parse. Called by `parse_args_for`
    /// after the clap parse, so subcommands are known-good;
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
            "kuberc" => Self::Kuberc,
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
            Self::Kuberc => "kuberc",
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
            Self::Diff(a) => a.kustomize.as_deref(),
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
