use super::*;
use anyhow::bail;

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
            ("--as-uid", &cli.impersonate_uid),
            ("--token", &cli.token),
            ("--token-file", &cli.token_file),
            ("--certificate-authority", &cli.certificate_authority),
            ("--client-certificate", &cli.client_certificate),
            ("--client-key", &cli.client_key),
            ("--tls-server-name", &cli.tls_server_name),
            ("--cache-dir", &cli.cache_dir),
            ("--server", &cli.server),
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
        request_timeout_duration(cli)?;
        let mut config = Self::connect_config(cli).await?;
        if let Some(server) = &cli.server {
            // #136: --server overrides only the cluster URL.
            // Kubeconfig CA/auth/context (loaded above) stay;
            // connect_config already fell back to a bare
            // in-cluster-less config only when no kubeconfig
            // is in play (see there).
            config.cluster_url = validate_cluster_url(server)?;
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
        apply_cli_overrides(&mut config, cli)?;
        set_user_agent_header(&mut config);
        // Pre-resolution template for exec-credential refresh
        // (#146): exec plugin intact, no resolved token/cert.
        let template = config.clone();
        // Exec plugin runs (and sleeps polling) on a blocking
        // thread, not a Tokio worker (#121).
        let (config, expires_at) = tokio::task::spawn_blocking(move || {
            let expires_at = resolve_exec_auth_once(&mut config)?;
            Ok::<_, anyhow::Error>((config, expires_at))
        })
        .await
        .map_err(|e| anyhow!("exec credential plugin task failed: {e}"))??;
        // Display/cache form only: never keep userinfo credentials.
        let cluster_url = normalize_cluster_url(&config.cluster_url.to_string());
        let default_namespace = config.default_namespace.clone();
        let client = Client::try_from(config).context("building kubernetes client")?;
        let refresh = expires_at
            .map(|expires_at| ExecRefresh::new(template, expires_at, crate::resource::now_unix()));

        let contexts = list_contexts(cli);
        let chosen = cli
            .context
            .as_deref()
            .and_then(|name| contexts.iter().find(|c| c.name == name))
            .or_else(|| contexts.iter().find(|c| c.current));
        let context_name = cli
            .context
            .clone()
            .or_else(|| chosen.map(|c| c.name.clone()))
            .unwrap_or_else(|| {
                if cli.server.is_some() {
                    "server".to_string()
                } else {
                    "in-cluster".to_string()
                }
            });
        let cluster_name = cli
            .cluster
            .clone()
            .or_else(|| chosen.map(|c| c.cluster.clone()))
            .unwrap_or_default();
        let user_name = cli
            .user
            .clone()
            .or_else(|| cli.impersonate.clone())
            .or_else(|| chosen.map(|c| c.user.clone()))
            .unwrap_or_default();
        let groups = if !cli.impersonate_group.is_empty() {
            cli.impersonate_group.clone()
        } else {
            chosen.map(|c| c.groups.clone()).unwrap_or_default()
        };
        let kubeconfig_path = crate::util::kubeconfig_paths(cli.kubeconfig.as_deref())
            .join(if cfg!(windows) { ";" } else { ":" });

        let discovery_cache_context = match &cli.user {
            Some(user) => format!("{context_name}\u{1f}user={user}\u{1f}cluster={cluster_name}"),
            None if cli.cluster.is_some() => format!("{context_name}\u{1f}cluster={cluster_name}"),
            None => context_name.clone(),
        };
        Ok(Self {
            state: std::sync::Arc::new(tokio::sync::Mutex::new(ClientState::new(client, refresh))),
            context_name,
            cluster_url,
            cluster_name,
            user_name,
            groups,
            kubeconfig_path,
            default_namespace,
            cache_dir: cli.cache_dir.clone(),
            discovery_cache_context,
            discovery_mem: Default::default(),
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
        // Always load through load_kubeconfig_files when a file
        // is in play (explicit, $KUBECONFIG, or ~/.kube/config):
        // it rewrites relative exec-plugin commands against the
        // kubeconfig directory, which from_kubeconfig cannot.
        let paths = crate::util::kubeconfig_paths(cli.kubeconfig.as_deref());
        let loaded = if cli.kubeconfig.is_some()
            || std::env::var_os("KUBECONFIG").is_some_and(|v| !v.is_empty())
            || paths.iter().any(|p| std::path::Path::new(p).exists())
        {
            let joined = paths.join(if cfg!(windows) { ";" } else { ":" });
            match load_kubeconfig_files(&joined) {
                Ok(kubeconfig) => Config::from_custom_kubeconfig(kubeconfig, &options).await,
                Err(e) => Err(e),
            }
        } else {
            Config::from_kubeconfig(&options).await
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
            // #136: --server with no kubeconfig in play is the
            // kubeconfig-less path (token/TLS globals apply on
            // top in connect()); with one in play the load above
            // succeeded or explicit-errored, preserving CA/auth.
            Err(_) if cli.server.is_some() => {
                Config::new(validate_cluster_url(cli.server.as_deref().unwrap())?)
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
    #[allow(dead_code)]
    pub fn from_url(url: &str, namespace: &str) -> Result<Self> {
        Self::from_url_with_auth(url, namespace, None, &Cli::default())
    }

    /// `--server` plus the connection globals carried on `cli`
    /// (`--token` resolved by the caller, TLS-skip, impersonation,
    /// CA/client cert/key, `--tls-server-name`,
    /// `--request-timeout`, `--cache-dir`; kubeconfig-less auth,
    /// #121/#126): the flags must take effect, not be rejected
    /// or dropped.
    pub fn from_url_with_auth(
        url: &str,
        namespace: &str,
        token: Option<&str>,
        cli: &Cli,
    ) -> Result<Self> {
        let uri = validate_cluster_url(url)?;
        if namespace.is_empty() {
            return Err(anyhow!("error: namespace must not be empty"));
        }
        let mut config = Config::new(uri);
        config.default_namespace = namespace.to_string();
        if let Some(token) = token.filter(|t| !t.is_empty()) {
            config.auth_info.token = Some(token.to_string().into());
        }
        apply_cli_overrides(&mut config, cli)?;
        set_user_agent_header(&mut config);
        let client = Client::try_from(config)?;
        Ok(Self {
            state: std::sync::Arc::new(tokio::sync::Mutex::new(ClientState::new(client, None))),
            context_name: "test".into(),
            cluster_url: crate::util::strip_url_userinfo(url),
            cluster_name: String::new(),
            user_name: String::new(),
            groups: Vec::new(),
            kubeconfig_path: String::new(),
            default_namespace: namespace.to_string(),
            cache_dir: cli.cache_dir.clone(),
            discovery_cache_context: "test".into(),
            discovery_mem: Default::default(),
        })
    }

    /// Collect a response body frame by frame, refusing to
    /// buffer past `max` bytes. kube-rs `request`/`request_text`
    /// (and its error handling) collect unbounded; every
    /// non-streaming API read goes through here instead.
    pub(crate) async fn collect_capped(body: kube::client::Body, max: usize) -> Result<Vec<u8>> {
        use http_body_util::BodyExt;
        let mut body = std::pin::pin!(body);
        let mut out: Vec<u8> = Vec::new();
        while let Some(frame) = body.as_mut().frame().await {
            let frame = frame.map_err(|e| anyhow!("{e}"))?;
            if let Ok(data) = frame.into_data() {
                if out.len() + data.len() > max {
                    bail!(
                        "error: API response exceeds {} byte cap; refusing to buffer it",
                        max
                    );
                }
                out.extend_from_slice(&data);
            }
        }
        Ok(out)
    }

    /// kube-rs `handle_api_errors`, with the error body capped:
    /// a 4xx/5xx becomes the same `ApiError: ...` message
    /// callers already match on (404/NotFound/406/...).
    pub(crate) async fn api_error(
        status: http::StatusCode,
        body: kube::client::Body,
    ) -> anyhow::Error {
        let bytes = Self::collect_capped(body, MAX_API_ERROR_BYTES)
            .await
            .unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let status_obj = serde_json::from_str::<kube::error::Status>(&text).unwrap_or_else(|_| {
            kube::error::Status::failure(text.trim(), "Failed to parse error data")
                .with_code(status.as_u16())
        });
        anyhow!("{}", kube::Error::Api(status_obj.boxed()))
    }

    /// Send a request and buffer the whole response under
    /// MAX_API_RESPONSE_BYTES (see client.rs).
    pub(crate) async fn send_capped(&self, req: Request<Vec<u8>>) -> Result<Vec<u8>> {
        let res = self
            .current_client()
            .await?
            .send(req.map(kube::client::Body::from))
            .await
            .map_err(|e| anyhow!("{e}"))?;
        let status = res.status();
        if status.is_client_error() || status.is_server_error() {
            return Err(Self::api_error(status, res.into_body()).await);
        }
        if let Some(len) = res
            .headers()
            .get(http::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<usize>().ok())
            && len > MAX_API_RESPONSE_BYTES
        {
            bail!(
                "error: API response exceeds {} byte cap; refusing to buffer it",
                MAX_API_RESPONSE_BYTES
            );
        }
        Self::collect_capped(res.into_body(), MAX_API_RESPONSE_BYTES).await
    }

    /// Streaming variant (watch/logs): body stays a stream
    /// under the callers' per-line caps, but a 4xx/5xx error
    /// body is capped like send_capped instead of kube-rs
    /// collecting it unbounded in handle_api_errors.
    pub(crate) async fn request_stream_capped(
        &self,
        req: Request<Vec<u8>>,
    ) -> Result<impl futures::AsyncBufRead + Send + Unpin + 'static> {
        use futures::TryStreamExt;
        use http_body_util::BodyExt;
        let res = self
            .current_client()
            .await?
            .send(req.map(kube::client::Body::from))
            .await
            .map_err(|e| anyhow!("{e}"))?;
        let status = res.status();
        if status.is_client_error() || status.is_server_error() {
            return Err(Self::api_error(status, res.into_body()).await);
        }
        let body = res
            .into_body()
            .into_data_stream()
            .map_err(|e| std::io::Error::other(e.to_string()));
        Ok(body.into_async_read())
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
        let bytes = self.send_capped(req).await?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// Raw proxy request (#144): forwards method, path,
    /// selected headers, and body bytes verbatim (YAML/SSA
    /// patches, HEAD/OPTIONS) and returns the raw response so
    /// status, Content-Type, and streaming (watch) bodies are
    /// preserved instead of buffered JSON.
    pub async fn proxy_request(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<http::Response<kube::client::Body>> {
        validate_api_path(path)?;
        let method = parse_raw_method(method)?;
        let mut builder = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        let req = builder.body(kube::client::Body::from(body))?;
        let res = self.current_client().await?.send(req).await?;
        Ok(res)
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
        let bytes = self
            .send_capped(req)
            .await
            .map_err(|e| anyhow!("{}: {e}", path_for_error(path)))?;
        serde_json::from_slice(&bytes).map_err(|e| anyhow!("{}: {e}", path_for_error(path)))
    }

    pub(crate) async fn request_text_accept(&self, path: &str, accept: &str) -> Result<String> {
        validate_api_path(path)?;
        let req = Request::builder()
            .method(Method::GET)
            .uri(path)
            .header("accept", accept)
            .body(Vec::new())?;
        let bytes = self
            .send_capped(req)
            .await
            .map_err(|e| anyhow!("{}: {e}", path_for_error(path)))?;
        String::from_utf8(bytes).map_err(|e| anyhow!("{}: {e}", path_for_error(path)))
    }
}

/// `--request-timeout` as a `Duration`: finite, non-negative Go
/// duration (#79/#126).
fn request_timeout_duration(cli: &Cli) -> Result<Option<std::time::Duration>> {
    match &cli.request_timeout {
        Some(timeout) => {
            let secs = parse_duration_secs(timeout).ok_or_else(|| {
                anyhow::anyhow!("error: invalid --request-timeout value \"{timeout}\"")
            })?;
            if secs == 0.0 {
                return Ok(None); // kubectl: 0 = no timeout
            }
            Ok(Some(std::time::Duration::try_from_secs_f64(secs).map_err(
                |_| anyhow::anyhow!("error: invalid --request-timeout value \"{timeout}\""),
            )?))
        }
        None => Ok(None),
    }
}

/// Validate a `--server` URL. Never echo it in errors: it may
/// carry userinfo or a query-string token. Credentials belong
/// in --token / kubeconfig, not in a URL that ends up in logs.
fn validate_cluster_url(url: &str) -> Result<http::Uri> {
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
    Ok(uri)
}

/// Apply the standard kubectl connection globals (#126) to a
/// kube config, shared by the kubeconfig and `--server` paths.
/// Explicit file flags clear the corresponding kubeconfig
/// `*-data` fields so the file actually wins.
fn apply_cli_overrides(config: &mut Config, cli: &Cli) -> Result<()> {
    for (flag, value) in [
        ("--as", &cli.impersonate),
        ("--as-uid", &cli.impersonate_uid),
        ("--certificate-authority", &cli.certificate_authority),
        ("--client-certificate", &cli.client_certificate),
        ("--client-key", &cli.client_key),
        ("--tls-server-name", &cli.tls_server_name),
        ("--cache-dir", &cli.cache_dir),
    ] {
        if value.as_deref() == Some("") {
            return Err(anyhow!("error: flag {flag} needs a value"));
        }
    }
    if cli.impersonate_group.iter().any(|g| g.is_empty()) {
        return Err(anyhow!("error: flag --as-group needs a value"));
    }
    if cli.insecure_skip_tls_verify {
        config.accept_invalid_certs = true;
    } else if cli.insecure_skip_tls_verify_set {
        // Explicit =false beats kubeconfig insecure-skip-tls-verify.
        config.accept_invalid_certs = false;
    }
    if let Some(user) = &cli.impersonate {
        config.auth_info.impersonate = Some(user.clone());
    }
    if !cli.impersonate_group.is_empty() {
        config.auth_info.impersonate_groups = Some(cli.impersonate_group.clone());
    }
    if let Some(uid) = &cli.impersonate_uid {
        config.auth_info.impersonate_uid = Some(uid.clone());
    }
    if let Some(duration) = request_timeout_duration(cli)? {
        config.read_timeout = Some(duration);
        config.connect_timeout = Some(duration);
    }
    if let Some(path) = &cli.certificate_authority {
        config.root_cert = None;
        config.root_cert_file = Some(std::path::PathBuf::from(path));
    }
    if let Some(path) = &cli.client_certificate {
        config.auth_info.client_certificate_data = None;
        config.auth_info.client_certificate = Some(path.clone());
    }
    if let Some(path) = &cli.client_key {
        config.auth_info.client_key_data = None;
        config.auth_info.client_key = Some(path.clone());
    }
    if let Some(name) = &cli.tls_server_name {
        config.tls_server_name = Some(name.clone());
    }
    // #136: --as-uid/--as-group without an impersonated user
    // (flag or kubeconfig) is a client error, like kubectl;
    // sending it earns an apiserver 500 / silent ignore.
    if config.auth_info.impersonate.is_none()
        && (config.auth_info.impersonate_uid.is_some()
            || config
                .auth_info
                .impersonate_groups
                .as_ref()
                .is_some_and(|g| !g.is_empty()))
    {
        return Err(anyhow!(
            "error: --as-uid and --as-group require --as to be specified"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_timeout_zero_is_no_timeout() {
        let cli = Cli {
            request_timeout: Some("0".into()),
            ..Default::default()
        };
        assert_eq!(request_timeout_duration(&cli).unwrap(), None);
    }

    #[test]
    fn cli_overrides_apply_126() {
        // #126: every connection global lands on the kube config,
        // clearing kubeconfig *-data fields the file flags replace.
        let mut config = Config::new("https://127.0.0.1:6443".parse().unwrap());
        config.root_cert = Some(vec![vec![1, 2, 3]]);
        config.auth_info.client_certificate_data = Some("data".into());
        config.auth_info.client_key_data = Some("data".into());
        let cli = Cli {
            request_timeout: Some("10s".into()),
            certificate_authority: Some("/tmp/ca.crt".into()),
            client_certificate: Some("/tmp/cert.pem".into()),
            client_key: Some("/tmp/key.pem".into()),
            impersonate: Some("alice".into()),
            impersonate_uid: Some("1234".into()),
            tls_server_name: Some("localhost".into()),
            ..Default::default()
        };
        apply_cli_overrides(&mut config, &cli).unwrap();
        assert_eq!(
            config.read_timeout,
            Some(std::time::Duration::from_secs(10))
        );
        assert_eq!(
            config.connect_timeout,
            Some(std::time::Duration::from_secs(10))
        );
        assert_eq!(config.root_cert, None);
        assert_eq!(
            config.root_cert_file,
            Some(std::path::PathBuf::from("/tmp/ca.crt"))
        );
        assert_eq!(config.auth_info.client_certificate_data, None);
        assert_eq!(
            config.auth_info.client_certificate.as_deref(),
            Some("/tmp/cert.pem")
        );
        assert!(config.auth_info.client_key_data.is_none());
        assert_eq!(config.auth_info.client_key.as_deref(), Some("/tmp/key.pem"));
        assert_eq!(config.auth_info.impersonate.as_deref(), Some("alice"));
        assert_eq!(config.auth_info.impersonate_uid.as_deref(), Some("1234"));
        assert_eq!(config.tls_server_name.as_deref(), Some("localhost"));
        // Explicit --insecure-skip-tls-verify=false overrides a
        // kubeconfig that disables verification.
        let mut config = Config::new("https://127.0.0.1:6443".parse().unwrap());
        config.accept_invalid_certs = true;
        let cli = Cli {
            insecure_skip_tls_verify: false,
            insecure_skip_tls_verify_set: true,
            ..Default::default()
        };
        apply_cli_overrides(&mut config, &cli).unwrap();
        assert!(!config.accept_invalid_certs);
        // Invalid / empty values error instead of being dropped.
        for cli in [
            Cli {
                request_timeout: Some("abc".into()),
                ..Default::default()
            },
            Cli {
                request_timeout: Some("inf".into()),
                ..Default::default()
            },
            Cli {
                impersonate_uid: Some(String::new()),
                ..Default::default()
            },
        ] {
            let mut config = Config::new("https://127.0.0.1:6443".parse().unwrap());
            assert!(apply_cli_overrides(&mut config, &cli).is_err());
        }
    }

    #[test]
    fn impersonate_uid_group_require_as_136() {
        for cli in [
            Cli {
                impersonate_uid: Some("1234".into()),
                ..Default::default()
            },
            Cli {
                impersonate_group: vec!["system:masters".into()],
                ..Default::default()
            },
        ] {
            let mut config = Config::new("https://127.0.0.1:6443".parse().unwrap());
            assert!(apply_cli_overrides(&mut config, &cli).is_err(), "{cli:?}");
        }
        // With --as (or a kubeconfig impersonate user) they apply.
        let cli = Cli {
            impersonate_uid: Some("1234".into()),
            ..Default::default()
        };
        let mut config = Config::new("https://127.0.0.1:6443".parse().unwrap());
        config.auth_info.impersonate = Some("alice".into());
        apply_cli_overrides(&mut config, &cli).unwrap();
        assert_eq!(config.auth_info.impersonate_uid.as_deref(), Some("1234"));
    }

    #[tokio::test]
    async fn server_override_keeps_kubeconfig_136() {
        // #136: --server replaces only cluster_url; the active
        // kubeconfig context/CA/auth stay in play.
        let dir =
            std::env::temp_dir().join(format!("kube-oxide-server-override-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let kubeconfig = dir.join("config");
        std::fs::write(
            &kubeconfig,
            "apiVersion: v1\nkind: Config\ncurrent-context: ctx\n\
             contexts:\n- name: ctx\n  context: {cluster: c, user: u, namespace: prod}\n\
             clusters:\n- name: c\n  cluster: {server: https://old.example:6443, insecure-skip-tls-verify: true}\n\
             users:\n- name: u\n  user: {token: abc}\n",
        )
        .unwrap();
        let cli = Cli {
            kubeconfig: Some(kubeconfig.to_string_lossy().to_string()),
            server: Some("https://127.0.0.1:6443".into()),
            ..Default::default()
        };
        let client = KubeClient::connect(&cli).await.unwrap();
        assert_eq!(client.cluster_url, "https://127.0.0.1:6443");
        assert_eq!(client.context_name, "ctx");
        assert_eq!(client.default_namespace, "prod");
        // Explicit kubeconfig that does not exist is still an
        // error with --server, not a bare unauthenticated client.
        let cli = Cli {
            kubeconfig: Some(dir.join("missing").to_string_lossy().to_string()),
            server: Some("https://127.0.0.1:6443".into()),
            ..Default::default()
        };
        assert!(KubeClient::connect(&cli).await.is_err());
        // Userinfo/query in --server still rejected.
        let cli = Cli {
            kubeconfig: Some(kubeconfig.to_string_lossy().to_string()),
            server: Some("https://user:pass@127.0.0.1:6443/?token=x".into()),
            ..Default::default()
        };
        assert!(KubeClient::connect(&cli).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
