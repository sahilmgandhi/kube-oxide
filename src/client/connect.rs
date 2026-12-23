use super::*;

impl KubeClient {
    pub async fn connect(cli: &Cli) -> Result<Self> {
        // Empty identity values must not fall back to the default
        // context / unauthenticated identity (wrong-cluster hazard).
        for (flag, value) in [
            ("--kubeconfig", &cli.kubeconfig),
            ("--context", &cli.context),
            ("--cluster", &cli.cluster),
            ("--user", &cli.user),
            ("--namespace", &cli.namespace),
            ("--as", &cli.impersonate),
            ("--token", &cli.token),
            ("--token-file", &cli.token_file),
        ] {
            if value.as_deref() == Some("") {
                return Err(anyhow!("error: flag {flag} needs a value"));
            }
        }
        if cli.impersonate_group.iter().any(|g| g.is_empty()) {
            return Err(anyhow!("error: flag --as-group needs a value"));
        }
        // #79: validate --request-timeout before anything else so an
        // invalid value errors instead of being silently ignored.
        let request_timeout = match &cli.request_timeout {
            Some(timeout) => {
                let secs = parse_duration_secs(timeout).ok_or_else(|| {
                    anyhow::anyhow!("error: invalid --request-timeout value \"{timeout}\"")
                })?;
                Some(std::time::Duration::try_from_secs_f64(secs).map_err(|_| {
                    anyhow::anyhow!("error: invalid --request-timeout value \"{timeout}\"")
                })?)
            }
            None => None,
        };
        let mut config = Self::connect_config(cli).await?;
        if cli.insecure_skip_tls_verify {
            config.accept_invalid_certs = true;
        }
        let token = match (&cli.token, &cli.token_file) {
            (Some(token), _) => Some(token.clone()),
            // Capped, FIFO-safe read: a token is small; a huge
            // or planted non-regular file must not OOM/hang.
            (None, Some(path)) => Some(
                crate::fsutil::read_text_capped(std::path::Path::new(path), 1024 * 1024)
                    .ok_or_else(|| {
                        anyhow!(
                            "reading --token-file {path}: missing, not a regular file, \
                         invalid UTF-8, or over 1 MiB"
                        )
                    })?
                    .trim()
                    .to_string(),
            )
            .filter(|token| !token.is_empty())
            .map(Some)
            .ok_or_else(|| anyhow!("reading --token-file: file contains no token"))?,
            (None, None) => std::env::var("KUBE_OXIDE_TOKEN").ok(),
        };
        if let Some(token) = token {
            config.auth_info.token = Some(token.into());
        }
        if let Some(ns) = &cli.namespace {
            config.default_namespace = ns.clone();
        }
        if let Some(user) = &cli.impersonate {
            config.auth_info.impersonate = Some(user.clone());
        }
        if !cli.impersonate_group.is_empty() {
            config.auth_info.impersonate_groups = Some(cli.impersonate_group.clone());
        }
        if let Some(duration) = request_timeout {
            config.read_timeout = Some(duration);
            config.connect_timeout = Some(duration);
        }
        if let Some(path) = &cli.certificate_authority {
            config.root_cert_file = Some(std::path::PathBuf::from(path));
        }
        if let Some(path) = &cli.client_certificate {
            config.auth_info.client_certificate = Some(path.clone());
        }
        if let Some(path) = &cli.client_key {
            config.auth_info.client_key = Some(path.clone());
        }
        // Exec plugin runs (and sleeps polling) on a blocking
        // thread, not a Tokio worker (#121).
        let mut config = tokio::task::spawn_blocking(move || {
            resolve_exec_auth_once(&mut config)?;
            Ok::<_, anyhow::Error>(config)
        })
        .await
        .map_err(|e| anyhow!("exec credential plugin task failed: {e}"))??;
        // Display/cache form only: never keep userinfo credentials.
        let cluster_url = normalize_cluster_url(&config.cluster_url.to_string());
        let default_namespace = config.default_namespace.clone();
        set_user_agent_header(&mut config);
        let client = Client::try_from(config).context("building kubernetes client")?;

        let contexts = list_contexts(cli);
        let context_name = cli
            .context
            .clone()
            .or_else(|| contexts.iter().find(|c| c.current).map(|c| c.name.clone()))
            .unwrap_or_else(|| "in-cluster".to_string());

        Ok(Self {
            client,
            context_name,
            cluster_url,
            default_namespace,
        })
    }

    async fn connect_config(cli: &Cli) -> Result<kube::Config> {
        let options = KubeConfigOptions {
            context: cli.context.clone(),
            cluster: cli.cluster.clone(),
            user: cli.user.clone(),
        };
        let explicit = cli.kubeconfig.is_some()
            || cli.context.is_some()
            || cli.cluster.is_some()
            || cli.user.is_some()
            || std::env::var_os("KUBECONFIG").is_some()
            || std::env::var_os("HOME")
                .map(|home| std::path::Path::new(&home).join(".kube/config").exists())
                .unwrap_or(false);
        // Honor --kubeconfig by loading that file (colon-separated
        // list merged first-wins, like kubectl) and handing it to
        // kube-rs directly: mutating KUBECONFIG via set_var inside
        // the multi-threaded Tokio runtime is UB (#66).
        let loaded = match &cli.kubeconfig {
            Some(path) => match load_kubeconfig_files(path) {
                Ok(kubeconfig) => Config::from_custom_kubeconfig(kubeconfig, &options).await,
                Err(e) => Err(e),
            },
            None => Config::from_kubeconfig(&options).await,
        };
        let config = match loaded {
            Ok(cfg) => cfg,
            Err(kubeconfig_err) if explicit => {
                // Never silently fall back to in-cluster credentials
                // when the user named a config/context/cluster/user.
                return Err(anyhow!(
                    "loading kubeconfig: {kubeconfig_err}\n\
                     Hint: check --kubeconfig/--context, or try --demo"
                ));
            }
            Err(kubeconfig_err) => Config::incluster().map_err(|_| {
                anyhow!(
                    "no kubeconfig found and not running in-cluster: {kubeconfig_err}\n\
                     Hint: set KUBECONFIG, pass --kubeconfig, or try --demo"
                )
            })?,
        };
        Ok(config)
    }

    /// Build a client against an explicit URL (tests, mock apiserver).
    // Used by tests/mock servers; production uses from_url_with_auth.
    #[allow(dead_code)]
    pub fn from_url(url: &str, namespace: &str) -> Result<Self> {
        Self::from_url_with_auth(url, namespace, None, false, None, &[])
    }

    /// `--server` + `--token`/`--insecure-skip-tls-verify`/`--as`
    /// (kubeconfig-less auth, #121): the flags must take effect,
    /// not be rejected or dropped.
    pub fn from_url_with_auth(
        url: &str,
        namespace: &str,
        token: Option<&str>,
        insecure: bool,
        impersonate: Option<&str>,
        impersonate_groups: &[String],
    ) -> Result<Self> {
        // Never echo the URL in errors: it may carry userinfo or a
        // query-string token. Credentials belong in --token /
        // kubeconfig, not in a --server URL that ends up in logs.
        let authority = url
            .split_once("://")
            .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""))
            .unwrap_or("");
        if authority.contains('@') || url.contains(['?', '#']) {
            return Err(anyhow!(
                "error: invalid cluster url (userinfo/query/fragment not allowed; expected http(s)://host[:port][/path])"
            ));
        }
        let uri: http::Uri = url.parse().context("parsing cluster url")?;
        if !matches!(uri.scheme_str(), Some("http" | "https")) || uri.host().is_none() {
            return Err(anyhow!(
                "error: invalid cluster url (expected http(s)://host[:port])"
            ));
        }
        if namespace.is_empty() {
            return Err(anyhow!("error: namespace must not be empty"));
        }
        let mut config = Config::new(uri);
        config.default_namespace = namespace.to_string();
        config.accept_invalid_certs = insecure;
        if let Some(token) = token.filter(|t| !t.is_empty()) {
            config.auth_info.token = Some(token.to_string().into());
        }
        if let Some(user) = impersonate {
            config.auth_info.impersonate = Some(user.to_string());
        }
        if !impersonate_groups.is_empty() {
            config.auth_info.impersonate_groups = Some(impersonate_groups.to_vec());
        }
        set_user_agent_header(&mut config);
        let client = Client::try_from(config)?;
        Ok(Self {
            client,
            context_name: "test".into(),
            cluster_url: crate::util::strip_url_userinfo(url),
            default_namespace: namespace.to_string(),
        })
    }

    /// Raw API request for kubectl-style subresources/reviews.
    pub async fn raw_request(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        let method = parse_raw_method(method)?;
        self.request_json(method, path, body).await
    }

    /// PATCH with an explicit content type (merge/strategic/json/SSA).
    pub async fn patch_typed(
        &self,
        path: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Result<Value> {
        validate_api_path(path)?;
        let req = Request::builder()
            .method(Method::PATCH)
            .uri(path)
            .header("accept", "application/json")
            .header("content-type", content_type)
            .body(body)?;
        let value: Value = self.client.request(req).await?;
        Ok(value)
    }

    pub(crate) async fn request_json(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        self.request_json_accept(method, path, body, "application/json")
            .await
    }

    pub(crate) async fn request_json_accept(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        accept: &str,
    ) -> Result<Value> {
        validate_api_path(path)?;
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("accept", accept);
        let req = match body {
            Some(body) => {
                builder = builder.header("content-type", "application/json");
                builder.body(serde_json::to_vec(&body)?)?
            }
            None => builder.body(Vec::new())?,
        };
        let value: Value = self
            .client
            .request(req)
            .await
            .map_err(|e| anyhow!("{}: {e}", path_for_error(path)))?;
        Ok(value)
    }

    pub(crate) async fn request_text_accept(&self, path: &str, accept: &str) -> Result<String> {
        validate_api_path(path)?;
        let req = Request::builder()
            .method(Method::GET)
            .uri(path)
            .header("accept", accept)
            .body(Vec::new())?;
        self.client
            .request_text(req)
            .await
            .map_err(|e| anyhow!("{}: {e}", path_for_error(path)))
    }
}
