use super::*;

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
    #[arg(long)]
    pub devel: bool,
    #[arg(long)]
    pub verify: bool,
    #[arg(long)]
    pub keyring: Option<String>,
    #[arg(long = "ca-file")]
    pub ca_file: Option<String>,
    #[arg(long = "cert-file")]
    pub cert_file: Option<String>,
    #[arg(long = "key-file")]
    pub key_file: Option<String>,
    #[arg(skip)]
    pub insecure_skip_tls_verify: bool,
    #[arg(long = "pass-credentials-all")]
    pub pass_credentials_all: bool,
    #[arg(long = "skip-schema-validation")]
    pub skip_schema_validation: bool,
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
            devel: b(o, &["--devel"]),
            verify: b(o, &["--verify"]),
            keyring: v(o, &["--keyring"]),
            ca_file: v(o, &["--ca-file"]),
            cert_file: v(o, &["--cert-file"]),
            key_file: v(o, &["--key-file"]),
            insecure_skip_tls_verify: b(o, &["--insecure-skip-tls-verify"]),
            pass_credentials_all: b(o, &["--pass-credentials-all"]),
            skip_schema_validation: b(o, &["--skip-schema-validation"]),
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
        #[allow(dead_code)]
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
    #[arg(long)]
    strict: bool = b(o, &["--strict"]),
    #[arg(long = "with-subcharts")]
    with_subcharts: bool = b(o, &["--with-subcharts"]),
    #[arg(long)]
    quiet: bool = b(o, &["--quiet"]),
    args: Vec<String> = pos_skip(o, 1),
});
helm_chart_args!(HelmShowArgs, "helm-oxide show", |o| {
    args: Vec<String> = pos_skip(o, 1),
});
helm_chart_args!(HelmInstallArgs, "helm-oxide install", |o| {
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
    #[arg(long = "wait-for-jobs")]
    wait_for_jobs: bool = b(o, &["--wait-for-jobs"]),
    #[arg(long = "no-hooks")]
    no_hooks: bool = b(o, &["--no-hooks"]),
    #[arg(long = "skip-crds")]
    skip_crds: bool = b(o, &["--skip-crds"]),
    #[arg(long = "render-subchart-notes")]
    render_subchart_notes: bool = b(o, &["--render-subchart-notes"]),
    #[arg(long)]
    description: Option<String> = v(o, &["--description"]),
    #[arg(long = "post-renderer")]
    post_renderer: Option<String> = v(o, &["--post-renderer"]),
    #[arg(long = "reset-values")]
    reset_values: bool = b(o, &["--reset-values"]),
    #[arg(long = "reset-then-reuse-values")]
    reset_then_reuse_values: bool = b(o, &["--reset-then-reuse-values"]),
    #[arg(long = "cleanup-on-fail")]
    cleanup_on_fail: bool = b(o, &["--cleanup-on-fail"]),
    #[arg(long)]
    force: bool = b(o, &["--force"]),
    #[arg(long = "take-ownership")]
    take_ownership: bool = b(o, &["--take-ownership"]),
    #[arg(long = "history-max")]
    history_max: Option<String> = v(o, &["--history-max"]),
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
    #[arg(long = "wait-for-jobs")]
    wait_for_jobs: bool = b(o, &["--wait-for-jobs"]),
    #[arg(long = "no-hooks")]
    no_hooks: bool = b(o, &["--no-hooks"]),
    #[arg(long = "skip-crds")]
    skip_crds: bool = b(o, &["--skip-crds"]),
    #[arg(long = "render-subchart-notes")]
    render_subchart_notes: bool = b(o, &["--render-subchart-notes"]),
    #[arg(long)]
    description: Option<String> = v(o, &["--description"]),
    #[arg(long = "post-renderer")]
    post_renderer: Option<String> = v(o, &["--post-renderer"]),
    #[arg(long = "reset-values")]
    reset_values: bool = b(o, &["--reset-values"]),
    #[arg(long = "reset-then-reuse-values")]
    reset_then_reuse_values: bool = b(o, &["--reset-then-reuse-values"]),
    #[arg(long = "cleanup-on-fail")]
    cleanup_on_fail: bool = b(o, &["--cleanup-on-fail"]),
    #[arg(long)]
    force: bool = b(o, &["--force"]),
    #[arg(long = "take-ownership")]
    take_ownership: bool = b(o, &["--take-ownership"]),
    #[arg(long = "history-max")]
    history_max: Option<String> = v(o, &["--history-max"]),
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
    // `-f` short added by the clap front-end (flattened common
    // args claim `-f` for --filename in this struct's own clap).
    #[arg(long)]
    filter: Option<String> = v(o, &["--filter", "-f"]),
    #[arg(short = 'a', long)]
    all: bool = b(o, &["--all", "-a"]),
    #[arg(short = 'd', long)]
    date: bool = b(o, &["--date", "-d"]),
    #[arg(short = 'm', long)]
    max: Option<String> = v(o, &["--max", "-m"]),
    #[arg(long)]
    offset: Option<String> = v(o, &["--offset"]),
    #[arg(short = 'r', long)]
    reverse: bool = b(o, &["--reverse", "-r"]),
    #[arg(long)]
    pending: bool = b(o, &["--pending"]),
    #[arg(long)]
    failed: bool = b(o, &["--failed"]),
    #[arg(long)]
    deployed: bool = b(o, &["--deployed"]),
    #[arg(long)]
    superseded: bool = b(o, &["--superseded"]),
    #[arg(long)]
    uninstalled: bool = b(o, &["--uninstalled"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmHistoryArgs, "helm-oxide history", HelmCommonArgs, |o| {
    #[arg(long)]
    max: Option<String> = v(o, &["--max"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmStatusArgs, "helm-oxide status", HelmCommonArgs, |o| {
    #[arg(long)]
    revision: Option<String> = v(o, &["--revision"]),
    #[arg(long = "show-desc")]
    show_desc: bool = b(o, &["--show-desc"]),
    #[arg(long = "show-resources")]
    show_resources: bool = b(o, &["--show-resources"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmGetArgs, "helm-oxide get", HelmCommonArgs, |o| {
    /// manifest|values|notes|hooks|metadata|all (first positional).
    #[arg(skip)]
    what: Option<String> = pos_skip(o, 1).into_iter().next(),
    #[arg(long)]
    all: bool = b(o, &["--all"]),
    #[arg(long)]
    revision: Option<String> = v(o, &["--revision"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmRollbackArgs, "helm-oxide rollback", HelmCommonArgs, |o| {
    #[arg(long = "no-hooks")]
    no_hooks: bool = b(o, &["--no-hooks"]),
    #[arg(long = "cleanup-on-fail")]
    cleanup_on_fail: bool = b(o, &["--cleanup-on-fail"]),
    #[arg(long = "recreate-pods")]
    recreate_pods: bool = b(o, &["--recreate-pods"]),
    #[arg(long)]
    wait: bool = b(o, &["--wait"]),
    #[arg(long)]
    force: bool = b(o, &["--force"]),
    #[arg(long = "history-max")]
    history_max: Option<String> = v(o, &["--history-max"]),
    #[arg(long)]
    timeout: Option<String> = v(o, &["--timeout"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmPackageArgs, "helm-oxide package", HelmCommonArgs, |o| {
    #[arg(short, long)]
    destination: Option<String> = v(o, &["-d", "--destination"]),
    #[arg(long)]
    version: Option<String> = v(o, &["--version"]),
    #[arg(long = "app-version")]
    app_version: Option<String> = v(o, &["--app-version"]),
    #[arg(long = "dependency-update")]
    dependency_update: bool = b(o, &["--dependency-update"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmPullArgs, "helm-oxide pull", HelmCommonArgs, |o| {
    #[arg(long = "plain-http")]
    plain_http: bool = b(o, &["--plain-http"]),
    #[arg(long)]
    devel: bool = b(o, &["--devel"]),
    #[arg(long)]
    verify: bool = b(o, &["--verify"]),
    #[arg(long)]
    keyring: Option<String> = v(o, &["--keyring"]),
    #[arg(long = "ca-file")]
    ca_file: Option<String> = v(o, &["--ca-file"]),
    #[arg(long = "cert-file")]
    cert_file: Option<String> = v(o, &["--cert-file"]),
    #[arg(long = "key-file")]
    key_file: Option<String> = v(o, &["--key-file"]),
    #[arg(skip)]
    insecure_skip_tls_verify: bool = b(o, &["--insecure-skip-tls-verify"]),
    #[arg(long = "pass-credentials-all")]
    pass_credentials_all: bool = b(o, &["--pass-credentials-all"]),
    #[arg(long)]
    untar: bool = b(o, &["--untar"]),
    #[arg(long)]
    untardir: Option<String> = v(o, &["--untardir"]),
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
typed_args!(HelmPushArgs, "helm-oxide push", HelmCommonArgs, |o| {
    #[arg(long = "plain-http")]
    plain_http: bool = b(o, &["--plain-http"]),
    #[arg(long = "ca-file")]
    ca_file: Option<String> = v(o, &["--ca-file"]),
    #[arg(long = "cert-file")]
    cert_file: Option<String> = v(o, &["--cert-file"]),
    #[arg(long = "key-file")]
    key_file: Option<String> = v(o, &["--key-file"]),
    #[arg(skip)]
    insecure_skip_tls_verify: bool = b(o, &["--insecure-skip-tls-verify"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmCreateArgs, "helm-oxide create", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmEnvArgs, "helm-oxide env", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmVersionArgs, "helm-oxide version", HelmCommonArgs, |o| {
    #[arg(long)]
    short: bool = b(o, &["--short"]),
    #[arg(long)]
    template: Option<String> = v(o, &["--template"]),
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
    #[arg(long)]
    filter: Vec<String> = vs(o, "--filter"),
    args: Vec<String> = pos_skip(o, 1),
});
// registry|plugin|verify: parsed, then rejected as unsupported.
typed_args!(HelmUnsupportedArgs, "helm-oxide registry", HelmCommonArgs, |o| {
    #[arg(skip)]
    subcommand: Option<String> = o.rest.first().cloned(),
    args: Vec<String> = pos_skip(o, 1),
});

// registry/plugin/verify/search-hub typed shapes: the clap
// front-end generates their flag sets from these structs (#84);
// dispatch still goes through HelmUnsupportedArgs/SearchRepo.
typed_args!(HelmRegistryLoginArgs, "helm-oxide registry login", HelmCommonArgs, |o| {
    #[arg(long = "password-stdin")]
    password_stdin: bool = b(o, &["--password-stdin"]),
    #[arg(long = "plain-http")]
    plain_http: bool = b(o, &["--plain-http"]),
    #[arg(long = "insecure")]
    insecure_flag: bool = b(o, &["--insecure"]),
    #[arg(short = 'u', long)]
    username: Option<String> = v(o, &["-u", "--username"]),
    #[arg(short = 'p', long)]
    password: Option<String> = v(o, &["-p", "--password"]),
    #[arg(long = "ca-file")]
    ca_file: Option<String> = v(o, &["--ca-file"]),
    #[arg(long = "cert-file")]
    cert_file: Option<String> = v(o, &["--cert-file"]),
    #[arg(long = "key-file")]
    key_file: Option<String> = v(o, &["--key-file"]),
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(HelmRegistryLogoutArgs, "helm-oxide registry logout", HelmCommonArgs, |o| {
    #[arg(long = "insecure")]
    insecure_flag: bool = b(o, &["--insecure"]),
    #[arg(long = "ca-file")]
    ca_file: Option<String> = v(o, &["--ca-file"]),
    #[arg(long = "cert-file")]
    cert_file: Option<String> = v(o, &["--cert-file"]),
    #[arg(long = "key-file")]
    key_file: Option<String> = v(o, &["--key-file"]),
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(HelmPluginInstallArgs, "helm-oxide plugin install", HelmCommonArgs, |o| {
    #[arg(long)]
    version: Option<String> = v(o, &["--version"]),
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(HelmPluginListArgs, "helm-oxide plugin list", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(HelmPluginUninstallArgs, "helm-oxide plugin uninstall", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(HelmPluginUpdateArgs, "helm-oxide plugin update", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(HelmVerifyArgs, "helm-oxide verify", HelmCommonArgs, |o| {
    #[arg(long)]
    keyring: Option<String> = v(o, &["--keyring"]),
    args: Vec<String> = pos_skip(o, 1),
});
typed_args!(HelmSearchHubArgs, "helm-oxide search hub", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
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
    #[arg(long = "ca-file")]
    ca_file: Option<String> = v(o, &["--ca-file"]),
    #[arg(long = "cert-file")]
    cert_file: Option<String> = v(o, &["--cert-file"]),
    #[arg(long = "key-file")]
    key_file: Option<String> = v(o, &["--key-file"]),
    #[arg(skip)]
    insecure_skip_tls_verify: bool = b(o, &["--insecure-skip-tls-verify"]),
    #[arg(long = "pass-credentials-all")]
    pass_credentials_all: bool = b(o, &["--pass-credentials-all"]),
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
typed_args!(HelmRepoIndexArgs, "helm-oxide repo index", HelmCommonArgs, |o| {
    #[arg(long)]
    url: Option<String> = v(o, &["--url"]),
    #[arg(long)]
    merge: Option<String> = v(o, &["--merge"]),
    args: Vec<String> = pos_skip(o, 2),
});
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum HelmRepoCommand {
    Add(HelmRepoAddArgs),
    List(HelmRepoListArgs),
    Update(HelmRepoUpdateArgs),
    Remove(HelmRepoRemoveArgs),
    Index(HelmRepoIndexArgs),
}
impl HelmRepoCommand {
    pub fn from_opts(o: &GlobalOpts) -> Self {
        match o.rest.get(1).map(|s| s.as_str()) {
            Some("list") => Self::List(HelmRepoListArgs::from_opts(o)),
            Some("update") => Self::Update(HelmRepoUpdateArgs::from_opts(o)),
            Some("remove") => Self::Remove(HelmRepoRemoveArgs::from_opts(o)),
            Some("index") => Self::Index(HelmRepoIndexArgs::from_opts(o)),
            _ => Self::Add(HelmRepoAddArgs::from_opts(o)),
        }
    }
    pub fn subcommand(&self) -> &'static str {
        match self {
            Self::Add(_) => "add",
            Self::List(_) => "list",
            Self::Update(_) => "update",
            Self::Remove(_) => "remove",
            Self::Index(_) => "index",
        }
    }
    pub fn args(&self) -> &[String] {
        match self {
            Self::Add(a) => &a.args,
            Self::List(a) => &a.args,
            Self::Update(a) => &a.args,
            Self::Remove(a) => &a.args,
            Self::Index(a) => &a.args,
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
    #[arg(long)]
    versions: bool = b(o, &["--versions"]),
    #[arg(long)]
    version: Option<String> = v(o, &["--version"]),
    #[arg(long)]
    regexp: bool = b(o, &["--regexp"]),
    #[arg(long)]
    devel: bool = b(o, &["--devel"]),
    #[arg(long = "max-col-width")]
    max_col_width: Option<String> = v(o, &["--max-col-width", "-l"]),
    args: Vec<String> = pos_skip(o, 2),
});

// helm dependency list|update|build
typed_args!(HelmDependencyListArgs, "helm-oxide dependency list", HelmCommonArgs, |o| {
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(HelmDependencyUpdateArgs, "helm-oxide dependency update", HelmCommonArgs, |o| {
    #[arg(long = "skip-refresh")]
    skip_refresh: bool = b(o, &["--skip-refresh"]),
    #[arg(long)]
    verify: bool = b(o, &["--verify"]),
    #[arg(long)]
    username: Option<String> = v(o, &["--username"]),
    #[arg(long)]
    password: Option<String> = v(o, &["--password"]),
    #[arg(long)]
    keyring: Option<String> = v(o, &["--keyring"]),
    args: Vec<String> = pos_skip(o, 2),
});
typed_args!(HelmDependencyBuildArgs, "helm-oxide dependency build", HelmCommonArgs, |o| {
    #[arg(long = "skip-refresh")]
    skip_refresh: bool = b(o, &["--skip-refresh"]),
    #[arg(long)]
    verify: bool = b(o, &["--verify"]),
    #[arg(long)]
    username: Option<String> = v(o, &["--username"]),
    #[arg(long)]
    password: Option<String> = v(o, &["--password"]),
    #[arg(long)]
    keyring: Option<String> = v(o, &["--keyring"]),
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
    Push(HelmPushArgs),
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
            Some("push") => Self::Push(HelmPushArgs::from_opts(o)),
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
            Self::Push(_) => "push",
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
            Self::Push(a) => &a.args,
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
    pub fn oci_devel(&self) -> bool {
        match self {
            Self::Pull(a) => a.devel,
            _ => self.chart().is_some_and(|c| c.devel),
        }
    }
    /// `--verify`/`--keyring` for chart downloads (#149).
    pub fn chart_verify(&self) -> (bool, Option<String>) {
        match self {
            Self::Pull(a) => (a.verify, a.keyring.clone()),
            _ => self
                .chart()
                .map(|c| (c.verify, c.keyring.clone()))
                .unwrap_or((false, None)),
        }
    }
    /// Chart-download TLS flags (#149): (insecure, ca, cert, key).
    pub fn chart_tls(&self) -> (bool, Option<String>, Option<String>, Option<String>) {
        match self {
            Self::Push(a) => (
                a.insecure_skip_tls_verify,
                a.ca_file.clone(),
                a.cert_file.clone(),
                a.key_file.clone(),
            ),
            Self::Pull(a) => (
                a.insecure_skip_tls_verify,
                a.ca_file.clone(),
                a.cert_file.clone(),
                a.key_file.clone(),
            ),
            _ => self
                .chart()
                .map(|c| {
                    (
                        c.insecure_skip_tls_verify,
                        c.ca_file.clone(),
                        c.cert_file.clone(),
                        c.key_file.clone(),
                    )
                })
                .unwrap_or((false, None, None, None)),
        }
    }
    pub fn skip_schema_validation(&self) -> bool {
        self.chart().is_some_and(|c| c.skip_schema_validation)
    }
    pub fn pass_credentials_all(&self) -> bool {
        match self {
            Self::Pull(a) => a.pass_credentials_all,
            _ => self.chart().is_some_and(|c| c.pass_credentials_all),
        }
    }
    pub fn oci_plain_http(&self) -> bool {
        match self {
            Self::Push(a) => a.plain_http,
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
            Self::Rollback(a) => a.wait,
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
            Self::Install(a) => a.no_hooks,
            Self::Upgrade(a) => a.no_hooks,
            _ => false,
        }
    }
    pub fn wait_for_jobs(&self) -> bool {
        match self {
            Self::Install(a) => a.wait_for_jobs,
            Self::Upgrade(a) => a.wait_for_jobs,
            _ => false,
        }
    }
    pub fn skip_crds(&self) -> bool {
        match self {
            Self::Install(a) => a.skip_crds,
            Self::Upgrade(a) => a.skip_crds,
            _ => false,
        }
    }
    pub fn render_subchart_notes(&self) -> bool {
        match self {
            Self::Install(a) => a.render_subchart_notes,
            Self::Upgrade(a) => a.render_subchart_notes,
            _ => false,
        }
    }
    pub fn description(&self) -> Option<String> {
        match self {
            Self::Install(a) => a.description.clone(),
            Self::Upgrade(a) => a.description.clone(),
            Self::Uninstall(a) => a.description.clone(),
            _ => None,
        }
    }
    pub fn post_renderer(&self) -> Option<String> {
        match self {
            Self::Install(a) => a.post_renderer.clone(),
            Self::Upgrade(a) => a.post_renderer.clone(),
            _ => None,
        }
    }
    pub fn reset_values(&self) -> bool {
        match self {
            Self::Install(a) => a.reset_values,
            Self::Upgrade(a) => a.reset_values,
            _ => false,
        }
    }
    pub fn reset_then_reuse_values(&self) -> bool {
        match self {
            Self::Install(a) => a.reset_then_reuse_values,
            Self::Upgrade(a) => a.reset_then_reuse_values,
            _ => false,
        }
    }
    pub fn cleanup_on_fail(&self) -> bool {
        match self {
            Self::Install(a) => a.cleanup_on_fail,
            Self::Upgrade(a) => a.cleanup_on_fail,
            Self::Rollback(a) => a.cleanup_on_fail,
            _ => false,
        }
    }
    pub fn take_ownership(&self) -> bool {
        match self {
            Self::Install(a) => a.take_ownership,
            Self::Upgrade(a) => a.take_ownership,
            _ => false,
        }
    }
    pub fn force(&self) -> bool {
        match self {
            Self::Install(a) => a.force,
            Self::Upgrade(a) => a.force,
            Self::Rollback(a) => a.force,
            _ => false,
        }
    }
    pub fn history_max(&self) -> Option<String> {
        match self {
            Self::Install(a) => a.history_max.clone(),
            Self::Upgrade(a) => a.history_max.clone(),
            Self::Rollback(a) => a.history_max.clone(),
            _ => None,
        }
    }
    pub fn recreate_pods(&self) -> bool {
        matches!(self, Self::Rollback(a) if a.recreate_pods)
    }
    pub fn revision(&self) -> Option<String> {
        match self {
            Self::Status(a) => a.revision.clone(),
            Self::Get(a) => a.revision.clone(),
            _ => None,
        }
    }
    pub fn cascade(&self) -> Option<String> {
        match self {
            Self::Uninstall(a) => a.cascade.clone(),
            _ => None,
        }
    }
}

// ---- krew ----
