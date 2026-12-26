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
        // Tokens after `--` are positionals, never flags (#105).
        for a in self.rest.iter().take_while(|a| a.as_str() != "--") {
            if a == flag {
                result = true;
            } else if let Some(v) = a.strip_prefix(&format!("{flag}=")) {
                // Fail closed: only pflag true spellings enable
                // a flag. `=FALSE`/`=f` are false, and a malformed
                // value must never turn on plain-http/insecure
                // (clap rejects those for known flags anyway).
                result = matches!(v, "true" | "True" | "TRUE" | "t" | "T" | "1" | "yes");
            }
        }
        result
    }
    pub(crate) fn flag_all(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut iter = self.rest.iter().take_while(|a| a.as_str() != "--");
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
    cli.token_file = opts.token_file.clone();
    cli.insecure_skip_tls_verify = opts.insecure;
    cli.insecure_skip_tls_verify_set = opts.insecure_set;
    cli.request_timeout = opts.request_timeout.clone();
    cli.certificate_authority = opts.certificate_authority.clone();
    cli.client_certificate = opts.client_certificate.clone();
    cli.client_key = opts.client_key.clone();
    cli.impersonate_uid = opts.impersonate_uid.clone();
    cli.cache_dir = opts.cache_dir.clone();
    cli.tls_server_name = opts.tls_server_name.clone();
    cli
}

/// `--server` builds a client against that URL. Token, TLS-skip,
/// impersonation and the other connection globals are honored
/// (kubeconfig-less auth, #121/#126);
/// kubeconfig/context/cluster/user still conflict, as
/// they would silently pick a different cluster/identity.
pub(crate) fn validate_server_combo(opts: &GlobalOpts) -> Result<()> {
    if opts.server.is_some()
        && (opts.context.is_some()
            || opts.kubeconfig.is_some()
            || opts.cluster.is_some()
            || opts.user.is_some())
    {
        bail!("error: --server cannot be combined with --context/--kubeconfig/--cluster/--user");
    }
    Ok(())
}

pub(crate) async fn connect(opts: &GlobalOpts) -> Result<KubeClient> {
    validate_server_combo(opts)?;
    if let Some(server) = &opts.server {
        // --token-file is honored with --server too (#121), not
        // just on the kubeconfig path: read it (capped, regular
        // file only) when no inline --token was given.
        let token_file_token;
        let token = match (&opts.token, &opts.token_file) {
            (Some(token), _) => Some(token.as_str()),
            (None, Some(path)) => {
                token_file_token =
                    crate::fsutil::read_text_capped(std::path::Path::new(path), 1024 * 1024)
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "reading --token-file {path}: missing, not a regular file, \
                         invalid UTF-8, or over 1 MiB"
                            )
                        })?
                        .trim()
                        .to_string();
                if token_file_token.is_empty() {
                    bail!("reading --token-file: file contains no token");
                }
                Some(token_file_token.as_str())
            }
            (None, None) => None,
        };
        return KubeClient::from_url_with_auth(
            server,
            opts.namespace
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("default"),
            token,
            &make_cli(opts),
        );
    }
    KubeClient::connect(&make_cli(opts)).await
}

/// Kubeconfig files parsed offline (no client construction, so
/// no exec credential plugin is ever spawned): first file wins
/// for current-context and named entries, like kubectl merging.
pub(crate) fn offline_kubeconfigs(opts: &GlobalOpts) -> Vec<crate::types::Kubeconfig> {
    crate::util::kubeconfig_paths(opts.kubeconfig.as_deref())
        .iter()
        .filter_map(|path| {
            let text =
                crate::fsutil::read_text_capped(std::path::Path::new(path), 16 * 1024 * 1024)?;
            let value: serde_json::Value = crate::yaml::from_str(&text).ok()?;
            Some(crate::types::Kubeconfig::parse(&value))
        })
        .collect()
}

/// Namespace from the selected kubeconfig context, read offline
/// for `--dry-run=client` previews (which must not connect or
/// run exec auth plugins just to learn the default namespace).
pub(crate) fn dry_run_context_namespace(opts: &GlobalOpts) -> Option<String> {
    let configs = offline_kubeconfigs(opts);
    let context_name = opts.context.clone().or_else(|| {
        configs
            .iter()
            .find_map(|c| c.current_context.clone())
            .filter(|s| !s.is_empty())
    })?;
    configs
        .iter()
        .flat_map(|c| c.contexts.iter())
        .find(|c| c.name.as_deref() == Some(context_name.as_str()))
        .and_then(|c| c.context.as_ref())
        .and_then(|body| body.namespace.clone())
        .filter(|s| !s.is_empty())
}

/// Validate an explicitly named dry-run target offline: a
/// `--kubeconfig /nonexistent` or `--context typo` is still an
/// error, not a silent preview against the default namespace.
fn validate_dry_run_target(opts: &GlobalOpts) -> Result<()> {
    if opts.kubeconfig.is_some() || std::env::var_os("KUBECONFIG").is_some_and(|v| !v.is_empty()) {
        for path in crate::util::kubeconfig_paths(opts.kubeconfig.as_deref()) {
            if !std::path::Path::new(&path).exists() {
                bail!("error: stat {path}: no such file or directory");
            }
        }
    }
    if opts.context.is_none() && opts.cluster.is_none() && opts.user.is_none() {
        return Ok(());
    }
    let configs = offline_kubeconfigs(opts);
    let has = |section: &str, want: &str| {
        configs
            .iter()
            .any(|c| c.entry_names(section).contains(&Some(want)))
    };
    if let Some(context) = &opts.context
        && !has("contexts", context)
    {
        bail!("error: context \"{context}\" does not exist");
    }
    if let Some(cluster) = &opts.cluster
        && !has("clusters", cluster)
    {
        bail!("error: cluster \"{cluster}\" does not exist");
    }
    if let Some(user) = &opts.user
        && !has("users", user)
    {
        bail!("error: user \"{user}\" does not exist");
    }
    Ok(())
}

/// Client for paths that can complete without a server under
/// `--dry-run=client` (create/apply/replace/run/... previews).
/// Client dry-run never connects: connecting would spawn
/// kubeconfig exec credential plugins (aws eks get-token, SSO
/// prompts) for a preview that sends nothing (#106). Explicit
/// kubeconfig/context/cluster/user names are validated offline
/// instead; the context namespace is read from the kubeconfig
/// file by `dry_run_context_namespace`. Paths that genuinely
/// need cluster data under client dry-run (selector delete,
/// apply --prune, helm upgrade of an existing release) already
/// bail clearly on `None`. Any non-dry-run (or server dry-run)
/// path gets `Some(client)` or the connect error.
pub(crate) async fn connect_optional_client_dry(opts: &GlobalOpts) -> Result<Option<KubeClient>> {
    validate_server_combo(opts)?;
    if !is_client_dry(opts) {
        return Ok(Some(connect(opts).await?));
    }
    validate_dry_run_target(opts)?;
    Ok(None)
}

#[cfg(test)]
mod dry_run_tests {
    use super::*;

    #[tokio::test]
    async fn client_dry_run_never_runs_exec_plugin() {
        // #106: --dry-run=client must not spawn kubeconfig exec
        // credential plugins; the context namespace is read
        // offline instead.
        let dir =
            std::env::temp_dir().join(format!("kube-oxide-dry-run-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("plugin-ran");
        let _ = std::fs::remove_file(&marker);
        let kubeconfig = dir.join("config");
        std::fs::write(
            &kubeconfig,
            format!(
                "apiVersion: v1\nkind: Config\ncurrent-context: ctx\n\
                 contexts:\n- name: ctx\n  context: {{cluster: c, user: u, namespace: prod}}\n\
                 clusters:\n- name: c\n  cluster: {{server: https://127.0.0.1:6443}}\n\
                 users:\n- name: u\n  user:\n    exec:\n      command: touch\n      args: [\"{}\"]\n",
                marker.display()
            ),
        )
        .unwrap();
        let opts = GlobalOpts {
            kubeconfig: Some(kubeconfig.to_string_lossy().to_string()),
            dry_run: Some("client".into()),
            ..Default::default()
        };
        let client = connect_optional_client_dry(&opts).await.unwrap();
        assert!(client.is_none());
        assert!(!marker.exists(), "exec plugin was spawned");
        assert_eq!(dry_run_context_namespace(&opts).as_deref(), Some("prod"));
        // A typo'd context is still an error, offline.
        let bad = GlobalOpts {
            context: Some("typo".into()),
            ..opts.clone()
        };
        assert!(connect_optional_client_dry(&bad).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
