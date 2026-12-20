use super::*;

/// Every command the kubectl front-end implements (unknown names
/// fall through to kubectl plugin discovery).
pub(crate) const KNOWN_COMMANDS: &[&str] = &[
    "get",
    "describe",
    "create",
    "apply",
    "delete",
    "edit",
    "patch",
    "replace",
    "scale",
    "rollout",
    "set",
    "expose",
    "run",
    "autoscale",
    "wait",
    "diff",
    "label",
    "annotate",
    "logs",
    "exec",
    "attach",
    "port-forward",
    "cp",
    "stern",
    "tree",
    "capacity",
    "ctx",
    "ns",
    "popeye",
    "conform",
    "validate",
    "kubecm",
    "debug",
    "proxy",
    "top",
    "events",
    "explain",
    "api-resources",
    "api-versions",
    "cluster-info",
    "version",
    "auth",
    "cordon",
    "uncordon",
    "drain",
    "taint",
    "certificate",
    "config",
    "completion",
    "kustomize",
    "helm",
    "krew",
    "plugin",
];

impl GlobalOpts {
    pub(crate) fn has(&self, flag: &str) -> bool {
        let mut result = false;
        for a in &self.rest {
            if a == flag {
                result = true;
            } else if let Some(v) = a.strip_prefix(&format!("{flag}=")) {
                result = !matches!(v, "false" | "0" | "no" | "");
            }
        }
        result
    }
    pub(crate) fn flag_all(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut iter = self.rest.iter();
        while let Some(arg) = iter.next() {
            if arg == name {
                if let Some(value) = iter.next() {
                    out.push(value.clone());
                }
            } else if let Some(value) = arg.strip_prefix(&format!("{name}=")) {
                out.push(value.to_string());
            }
        }
        out
    }
    pub(crate) fn flag(&self, name: &str) -> Option<String> {
        flag_value(&self.rest, name)
    }
}

pub(crate) fn make_cli(opts: &GlobalOpts) -> Cli {
    let mut cli = Cli::parse_from(["kube-oxide"]);
    cli.namespace = opts.namespace.clone();
    cli.all_namespaces = opts.all_namespaces;
    cli.context = opts.context.clone();
    cli.kubeconfig = opts.kubeconfig.clone();
    cli.cluster = opts.cluster.clone();
    cli.user = opts.user.clone();
    cli.impersonate = opts.impersonate.clone();
    cli.impersonate_group = opts.impersonate_groups.clone();
    cli.token = opts.token.clone();
    cli.insecure_skip_tls_verify = opts.insecure;
    cli
}

/// `--server` builds an anonymous client against that URL; it
/// cannot honor kubeconfig/context/token/impersonation/TLS flags.
/// Refuse the combination instead of silently dropping the auth
/// the user asked for (wrong identity, or unauthenticated).
pub(crate) fn validate_server_combo(opts: &GlobalOpts) -> Result<()> {
    if opts.server.is_some()
        && (opts.context.is_some()
            || opts.kubeconfig.is_some()
            || opts.cluster.is_some()
            || opts.user.is_some()
            || opts.impersonate.is_some()
            || !opts.impersonate_groups.is_empty()
            || opts.token.is_some()
            || opts.insecure)
    {
        bail!(
            "error: --server cannot be combined with --context/--kubeconfig/--cluster/--user/--as/--as-group/--token/--insecure-skip-tls-verify (auth would be dropped)"
        );
    }
    Ok(())
}

pub(crate) async fn connect(opts: &GlobalOpts) -> Result<KubeClient> {
    validate_server_combo(opts)?;
    if let Some(server) = &opts.server {
        return KubeClient::from_url(
            server,
            opts.namespace
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("default"),
        );
    }
    KubeClient::connect(&make_cli(opts)).await
}

/// Client for paths that can complete without a server under
/// `--dry-run=client` (create/apply/replace/run/... previews):
/// with no kubeconfig present the preview still works, like
/// kubectl. `None` only for client dry-run when connecting
/// failed and the user did not explicitly name a kubeconfig /
/// context / identity — an explicit `--kubeconfig /nonexistent`
/// or `--context typo` is still an error, not a silent preview
/// against the default namespace. Any non-dry-run (or server
/// dry-run) path gets `Some(client)` or the connect error.
pub(crate) async fn connect_optional_client_dry(opts: &GlobalOpts) -> Result<Option<KubeClient>> {
    validate_server_combo(opts)?;
    if !is_client_dry(opts) {
        return Ok(Some(connect(opts).await?));
    }
    if let Some(kubeconfig) = &opts.kubeconfig {
        for path in crate::util::kubeconfig_paths(Some(kubeconfig)) {
            if !std::path::Path::new(&path).exists() {
                bail!("error: stat {path}: no such file or directory");
            }
        }
    }
    let explicit_target = opts.kubeconfig.is_some()
        // $KUBECONFIG names a config just as explicitly as the flag.
        || std::env::var_os("KUBECONFIG").is_some_and(|v| !v.is_empty())
        || opts.context.is_some()
        || opts.cluster.is_some()
        || opts.user.is_some()
        || opts.impersonate.is_some()
        || !opts.impersonate_groups.is_empty()
        || opts.token.is_some()
        || opts.server.is_some();
    match connect(opts).await {
        Ok(client) => Ok(Some(client)),
        // An explicit but empty/context-less kubeconfig is an
        // offline preview request, not a typo'd context: no
        // host config (or its exec plugin) is consulted (#99).
        Err(e)
            if opts.kubeconfig.is_some()
                && opts.context.is_none()
                && e.to_string()
                    .contains("failed to determine current context") =>
        {
            Ok(None)
        }
        Err(e) if explicit_target => Err(e),
        Err(_) => Ok(None),
    }
}
