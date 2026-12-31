use super::*;

/// List contexts from the kubeconfig file(s), for the contexts view.
pub(crate) fn list_contexts(cli: &Cli) -> Vec<ContextInfo> {
    let mut out = Vec::new();
    // Merged current-context is first-file-wins; later files'
    // current-context must not mark their contexts current.
    let mut current: Option<String> = None;
    for path in crate::util::kubeconfig_paths(cli.kubeconfig.as_deref()) {
        let Ok(kc) = Kubeconfig::read_from(&path) else {
            continue;
        };
        if current.is_none() {
            current = kc.current_context.clone();
        }
        let current = current.clone().unwrap_or_default();
        for named in &kc.contexts {
            let ctx = named.context.clone().unwrap_or_default();
            let user = ctx.user.clone().unwrap_or_default();
            let groups = kc
                .auth_infos
                .iter()
                .find(|a| a.name == user)
                .and_then(|a| a.auth_info.as_ref())
                .and_then(|info| info.impersonate_groups.clone())
                .unwrap_or_default();
            out.push(ContextInfo {
                name: named.name.clone(),
                cluster: ctx.cluster.clone(),
                user,
                groups,
                namespace: ctx.namespace.clone().unwrap_or_default(),
                current: named.name == current,
            });
        }
    }
    out
}

/// Run a kubeconfig exec credential plugin once for this client
/// generation and fold the result into the config. kube-rs
/// otherwise invokes it repeatedly while building the client
/// (auth layer + TLS identity), which is ~1s+ per extra
/// `aws eks get-token` run (issue #8). The returned
/// `expirationTimestamp` drives `ClientState` refresh (#146):
/// before a later request, an expired/expiring credential is
/// re-fetched and the kube-rs client rebuilt, so long-lived
/// watch/log/port-forward/proxy processes survive token expiry
/// for every new request or connection.
/// Non-interactive exec plugins get this long to produce a
/// credential; a hung plugin must not hang every command forever.
/// Interactive plugins (a human may be typing a login/MFA
/// prompt) get the longer cap below — generous, but still
/// bounded: the default `IfAvailable` mode with a terminal is
/// the common case, and exempting it would leave the usual
/// invocation with no timeout at all.
pub(crate) const EXEC_PLUGIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
pub(crate) const EXEC_PLUGIN_INTERACTIVE_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(600);

/// Run an exec credential plugin, returning stdout capped at
/// 1 MiB (an ExecCredential is a token or a PEM pair; anything
/// larger is a runaway/malicious plugin, not a credential).
/// With `timeout`, the child is killed on expiry. Stdout is read
/// on a side thread so a plugin that never closes stdout (or
/// never exits) is still bounded by the deadline; the reader
/// thread is detached rather than joined on the kill path, since
/// a grandchild inheriting the pipe could otherwise keep it —
/// and us — blocked past the deadline.
/// TUI active: exec-plugin stderr must be captured, not
/// inherited onto the alternate screen (k9s #4482).
pub(crate) static CAPTURE_EXEC_STDERR: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn run_exec_plugin(
    cmd: &mut std::process::Command,
    command: &str,
    timeout: Option<std::time::Duration>,
) -> Result<Vec<u8>> {
    use std::io::Read;
    const MAX_EXEC_CREDENTIAL_BYTES: u64 = 1024 * 1024;
    let mut child = cmd
        .spawn()
        .map_err(|e| anyhow!("unable to run auth exec {command}: {e}"))?;
    let (tx, rx) = std::sync::mpsc::channel::<std::io::Result<Vec<u8>>>();
    match child.stdout.take() {
        Some(out) => {
            std::thread::spawn(move || {
                let mut stdout = Vec::new();
                let result = out
                    .take(MAX_EXEC_CREDENTIAL_BYTES + 1)
                    .read_to_end(&mut stdout)
                    .map(|_| stdout);
                let _ = tx.send(result);
            });
        }
        None => {
            let _ = tx.send(Ok(Vec::new()));
        }
    }
    let (etx, erx) = std::sync::mpsc::channel::<Vec<u8>>();
    match child.stderr.take() {
        Some(err) => {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = err.take(64 * 1024).read_to_end(&mut buf);
                let _ = etx.send(buf);
            });
        }
        None => {
            let _ = etx.send(Vec::new());
        }
    }
    let stderr_suffix = |erx: &std::sync::mpsc::Receiver<Vec<u8>>| -> String {
        match erx.recv_timeout(std::time::Duration::from_millis(50)) {
            Ok(bytes) if !bytes.is_empty() => {
                format!(": {}", String::from_utf8_lossy(&bytes).trim())
            }
            _ => String::new(),
        }
    };
    let deadline = timeout.map(|t| std::time::Instant::now() + t);
    let mut stdout: Option<Vec<u8>> = None;
    let mut status: Option<std::process::ExitStatus> = None;
    loop {
        if stdout.is_none() {
            match rx.try_recv() {
                Ok(Ok(bytes)) if bytes.len() as u64 > MAX_EXEC_CREDENTIAL_BYTES => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(anyhow!(
                        "auth exec command '{command}' produced oversized output \
                         (>{MAX_EXEC_CREDENTIAL_BYTES} bytes)"
                    ));
                }
                Ok(Ok(bytes)) => stdout = Some(bytes),
                Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(anyhow!(
                        "auth exec command '{command}' produced unreadable output"
                    ));
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if status.is_none() {
            match child.try_wait() {
                Ok(Some(s)) => status = Some(s),
                Ok(None) => {}
                Err(e) => return Err(anyhow!("unable to run auth exec {command}: {e}")),
            }
        }
        #[allow(clippy::unnecessary_unwrap)]
        if stdout.is_some() && status.is_some() {
            let bytes = stdout.take().unwrap();
            let status = status.unwrap();
            if !status.success() {
                return Err(anyhow!(
                    "auth exec command '{command}' failed with status {status}{}",
                    stderr_suffix(&erx)
                ));
            }
            return Ok(bytes);
        }
        if let Some(deadline) = deadline
            && std::time::Instant::now() >= deadline
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(anyhow!(
                "auth exec command '{command}' timed out after {:?} and was killed{}",
                timeout.unwrap_or_default(),
                stderr_suffix(&erx)
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

pub(crate) fn resolve_exec_auth_once(config: &mut Config) -> Result<Option<i64>> {
    let Some(exec) = config.auth_info.exec.take() else {
        return Ok(None);
    };
    // Explicit token / client cert already wins; don't run the plugin.
    if config.auth_info.token.is_some()
        || config.auth_info.client_certificate_data.is_some()
        || config.auth_info.client_certificate.is_some()
    {
        return Ok(None);
    }
    let command = exec
        .command
        .clone()
        .ok_or_else(|| anyhow!("exec credential plugin: command must be specified"))?;
    let mut cmd = std::process::Command::new(&command);
    cmd.env_remove("KUBE_OXIDE_TOKEN");
    cmd.args(exec.args.clone().unwrap_or_default());
    if let Some(env) = &exec.env {
        // kubeconfig exec.env is a list of {name, value} maps, not
        // arbitrary key/value pairs (#44).
        for pair in env {
            if let (Some(name), Some(value)) = (pair.get("name"), pair.get("value")) {
                cmd.env(name, value);
            }
        }
    }
    if exec.provide_cluster_info {
        // Never hand the plugin userinfo/query credentials that
        // happened to be embedded in the cluster URL.
        let server = config.cluster_url.to_string();
        let server = server.split(['?', '#']).next().unwrap_or(&server);
        let mut cluster = serde_json::json!({
            "server": crate::util::strip_url_userinfo(server),
            "insecure-skip-tls-verify": config.accept_invalid_certs,
        });
        // certificate-authority-data is base64(PEM); root_cert
        // entries are DER, so re-wrap each as PEM first. A
        // --certificate-authority file wins over kubeconfig data.
        let ca_pem: Vec<u8> = if let Some(path) = &config.root_cert_file {
            std::fs::read(path).unwrap_or_default()
        } else if let Some(certs) = &config.root_cert {
            certs
                .iter()
                .flat_map(|der| {
                    let b64 = crate::util::base64_encode(der);
                    let mut pem = String::from("-----BEGIN CERTIFICATE-----\n");
                    for chunk in b64.as_bytes().chunks(64) {
                        pem.push_str(std::str::from_utf8(chunk).unwrap_or_default());
                        pem.push('\n');
                    }
                    pem.push_str("-----END CERTIFICATE-----\n");
                    pem.into_bytes()
                })
                .collect()
        } else {
            Vec::new()
        };
        if !ca_pem.is_empty() {
            cluster["certificate-authority-data"] =
                Value::String(crate::util::base64_encode(&ca_pem));
        }
        if let Some(proxy) = &config.proxy_url {
            cluster["proxy-url"] =
                Value::String(crate::util::strip_url_userinfo(&proxy.to_string()));
        }
        if let Some(name) = &config.tls_server_name {
            cluster["tls-server-name"] = Value::String(name.clone());
        }
        // Cluster extension config for the plugin (#146):
        // kube-rs surfaces it on exec.cluster, and an inline
        // exec.config round-trips through ExecConfig.other.
        if let Some(cfg) = exec
            .cluster
            .as_ref()
            .and_then(|c| c.config.clone())
            .or_else(|| exec.other.get("config").cloned())
        {
            cluster["config"] = cfg;
        }
        let info = serde_json::json!({
            "kind": "ExecCredential",
            "apiVersion": exec.api_version.clone().unwrap_or_else(|| "client.authentication.k8s.io/v1".into()),
            "spec": {
                "interactive": std::io::IsTerminal::is_terminal(&std::io::stdin()),
                "cluster": cluster,
            }
        });
        cmd.env("KUBERNETES_EXEC_INFO", info.to_string());
    }
    // interactiveMode: Never gets no stdin; IfAvailable/Always
    // inherit it so login plugins can prompt. Stderr is inherited
    // (prompts/diagnostics, like kubectl) instead of being
    // captured and discarded; stdout is the credential channel
    // and is size-capped so a runaway plugin cannot OOM us.
    // A plugin is only treated as interactive when a human can
    // actually answer it: Always, or IfAvailable (the default)
    // with a terminal on stdin. Non-interactive runs get a
    // timeout so a hung plugin cannot hang the command forever;
    // interactive ones get a long but finite cap for MFA/login
    // prompts.
    use std::io::IsTerminal;
    let interactive = match exec.interactive_mode {
        Some(kube::config::ExecInteractiveMode::Never) => false,
        Some(kube::config::ExecInteractiveMode::Always) => {
            // Always requires a terminal; without one it would
            // hang to the interactive timeout (#121).
            if !std::io::stdin().is_terminal() {
                return Err(anyhow!(
                    "exec credential plugin requires interactive mode but stdin is not a terminal"
                ));
            }
            true
        }
        _ => std::io::stdin().is_terminal(),
    };
    cmd.stdin(if interactive {
        std::process::Stdio::inherit()
    } else {
        std::process::Stdio::null()
    });
    cmd.stderr(
        if CAPTURE_EXEC_STDERR.load(std::sync::atomic::Ordering::Relaxed) || !interactive {
            std::process::Stdio::piped()
        } else {
            std::process::Stdio::inherit()
        },
    );
    cmd.stdout(std::process::Stdio::piped());
    let timeout = Some(if interactive {
        EXEC_PLUGIN_INTERACTIVE_TIMEOUT
    } else {
        EXEC_PLUGIN_TIMEOUT
    });
    let stdout = run_exec_plugin(&mut cmd, &command, timeout)?;
    let cred_value: Value = serde_json::from_slice(&stdout)
        .map_err(|e| anyhow!("failed to parse exec credential output: {e}"))?;
    let cred = ExecCredential::parse(&cred_value);
    if let Some(kind) = cred.kind
        && kind != "ExecCredential"
    {
        return Err(anyhow!(
            "exec-plugin response kind \"{kind}\" is not ExecCredential"
        ));
    }
    if let (Some(want), Some(got)) = (exec.api_version.as_deref(), cred.api_version)
        && want != got
    {
        return Err(anyhow!(
            "exec-plugin response apiVersion \"{got}\" does not match requested \"{want}\""
        ));
    }
    let status = cred
        .status
        .ok_or_else(|| anyhow!("exec-plugin response did not contain a status"))?;
    if let (Some(cert), Some(key)) = (
        status.client_certificate_data.filter(|s| !s.is_empty()),
        status.client_key_data.filter(|s| !s.is_empty()),
    ) {
        // kubeconfig *-data fields are base64 PEM; ExecCredential
        // returns raw PEM, so encode to match.
        config.auth_info.client_certificate_data =
            Some(crate::util::base64_encode(cert.as_bytes()));
        config.auth_info.client_key_data = Some(crate::util::base64_encode(key.as_bytes()).into());
    } else if let Some(token) = status.token.filter(|s| !s.is_empty()) {
        config.auth_info.token = Some(token.to_string().into());
    } else {
        return Err(anyhow!(
            "exec-plugin response contained neither token nor client certificate"
        ));
    }
    // A malformed expirationTimestamp cannot drive refresh;
    // fail closed like client-go/kube-rs instead of silently
    // caching the credential forever (#146).
    match status.expiration_timestamp.filter(|s| !s.is_empty()) {
        Some(ts) => crate::resource::parse_rfc3339_unix(ts)
            .map(Some)
            .ok_or_else(|| anyhow!("exec-plugin response has malformed expirationTimestamp")),
        None => Ok(None),
    }
}

/// Everything needed to mint a fresh client when an exec
/// credential expires: the pre-resolution config (exec plugin
/// intact, no resolved token/cert baked in) plus the current
/// credential's expiry (#146).
#[derive(Clone)]
pub(crate) struct ExecRefresh {
    pub(crate) template: Config,
    /// Earliest next refresh. Short-TTL (<= margin) or
    /// clock-skewed credentials would otherwise re-spawn the
    /// plugin and drop the HTTP/2 pool on every request.
    pub(crate) refresh_at: i64,
}

/// Refresh this far before expiry, matching kube-rs/client-go
/// wiggle room so a request never starts with a token that
/// expires mid-flight.
pub(crate) const EXEC_REFRESH_MARGIN_SECS: i64 = 60;
/// Floor between refreshes when a fresh credential is already
/// inside the margin (short TTL / skewed expiry).
pub(crate) const EXEC_REFRESH_MIN_INTERVAL_SECS: i64 = 10;

impl ExecRefresh {
    pub(crate) fn new(template: Config, expires_at: i64, now: i64) -> Self {
        let refresh_at = expires_at.saturating_sub(EXEC_REFRESH_MARGIN_SECS);
        let refresh_at = if refresh_at <= now {
            // Already inside the margin: refresh halfway to
            // expiry, at least the min interval from now.
            let half = now.saturating_add((expires_at.saturating_sub(now)) / 2);
            half.max(now.saturating_add(EXEC_REFRESH_MIN_INTERVAL_SECS))
        } else {
            refresh_at
        };
        Self {
            template,
            refresh_at,
        }
    }

    pub(crate) fn due(&self, now: i64) -> bool {
        now >= self.refresh_at
    }

    /// Re-run the plugin against the template and build the
    /// replacement client. On error nothing is mutated, so the
    /// caller keeps the old client and the next request retries.
    pub(crate) fn rebuild(&self) -> Result<(Client, Option<ExecRefresh>)> {
        let mut config = self.template.clone();
        let expires_at = resolve_exec_auth_once(&mut config)?;
        let client = Client::try_from(config).context("building kubernetes client")?;
        let refresh = expires_at.map(|expires_at| {
            ExecRefresh::new(
                self.template.clone(),
                expires_at,
                crate::resource::now_unix(),
            )
        });
        Ok((client, refresh))
    }
}

/// Load one kubeconfig file, or a colon-separated list merged
/// first-wins by entry name (kubectl semantics).
pub(crate) fn load_kubeconfig_files(
    path: &str,
) -> Result<Kubeconfig, kube::config::KubeconfigError> {
    let mut merged: Option<Kubeconfig> = None;
    for file in path
        .split(if cfg!(windows) { ';' } else { ':' })
        .filter(|f| !f.is_empty())
    {
        let mut kc = Kubeconfig::read_from(file)?;
        // client-go semantics: a relative exec command with a
        // path separator is relative to the kubeconfig file's
        // directory, never the cwd (an untrusted checkout must
        // not supply the auth plugin binary).
        if let Some(dir) = std::path::Path::new(file).parent() {
            // Relative cert/key/token paths resolve against this
            // file's directory, not cwd (#146).
            let resolve = |slot: &mut Option<String>| {
                if let Some(path) = slot.as_deref()
                    && std::path::Path::new(path).is_relative()
                {
                    *slot = Some(dir.join(path).to_string_lossy().into_owned());
                }
            };
            for cluster in &mut kc.clusters {
                if let Some(c) = &mut cluster.cluster {
                    resolve(&mut c.certificate_authority);
                }
            }
            for auth in &mut kc.auth_infos {
                if let Some(a) = &mut auth.auth_info {
                    resolve(&mut a.client_certificate);
                    resolve(&mut a.client_key);
                    resolve(&mut a.token_file);
                }
            }
            for auth in &mut kc.auth_infos {
                if let Some(exec) = auth.auth_info.as_mut().and_then(|a| a.exec.as_mut())
                    && let Some(command) = &exec.command
                {
                    let cmd_path = std::path::Path::new(command);
                    if cmd_path.is_relative() && command.contains(std::path::MAIN_SEPARATOR) {
                        exec.command = Some(dir.join(cmd_path).to_string_lossy().into_owned());
                    }
                }
            }
        }
        match &mut merged {
            None => merged = Some(kc),
            Some(base) => {
                for cluster in kc.clusters {
                    if !base.clusters.iter().any(|c| c.name == cluster.name) {
                        base.clusters.push(cluster);
                    }
                }
                for auth in kc.auth_infos {
                    if !base.auth_infos.iter().any(|a| a.name == auth.name) {
                        base.auth_infos.push(auth);
                    }
                }
                for context in kc.contexts {
                    if !base.contexts.iter().any(|c| c.name == context.name) {
                        base.contexts.push(context);
                    }
                }
                if base.current_context.as_deref().is_none_or(|c| c.is_empty()) {
                    base.current_context = kc.current_context;
                }
            }
        }
    }
    merged.ok_or_else(|| {
        kube::config::KubeconfigError::ReadConfig(
            std::io::Error::new(std::io::ErrorKind::NotFound, "empty --kubeconfig"),
            path.into(),
        )
    })
}

/// HTTP method for `raw_request`: unknown verbs are an error, not
/// a silent GET (a typo'd DELETE must never become a read that
/// reports success, and proxy must not downgrade writes).
pub(crate) fn parse_raw_method(method: &str) -> Result<Method> {
    Ok(match method {
        "GET" => Method::GET,
        "POST" => Method::POST,
        "PUT" => Method::PUT,
        "PATCH" => Method::PATCH,
        "DELETE" => Method::DELETE,
        "HEAD" => Method::HEAD,
        "OPTIONS" => Method::OPTIONS,
        other => return Err(anyhow!("error: unsupported HTTP method \"{other}\"")),
    })
}

/// API paths handed to kube-rs must stay path-absolute on the
/// configured cluster: an absolute URI or `//host` path (e.g. via
/// `kubectl proxy` or a future raw_request caller) must never turn
/// the authenticated client into an SSRF oracle for another host.
pub(crate) fn validate_api_path(path: &str) -> Result<()> {
    if !path.starts_with('/')
        || path.starts_with("//")
        || path.contains('\\')
        || path.chars().any(|c| c.is_control() || c == ' ')
    {
        return Err(anyhow!("error: invalid API path"));
    }
    Ok(())
}

/// Path safe to echo in an error: query strings carry selectors
/// and `continue` tokens, neither belongs in terminal output/logs.
pub(crate) fn path_for_error(path: &str) -> String {
    crate::ui::clean_text(path.split('?').next().unwrap_or(path))
}

/// Advance a list `continue` token, rejecting repeats: a server
/// (or aggregated API) returning the same token forever would
/// otherwise loop until OOM.
pub(crate) fn advance_continue(
    seen: &mut std::collections::HashSet<String>,
    next: Option<String>,
) -> Result<Option<String>> {
    // Distinct-token flood: cap pages so a hostile/broken
    // server cannot loop the list forever (#121).
    if seen.len() > 10_000 {
        return Err(anyhow!(
            "error: server returned too many continue pages; aborting list"
        ));
    }
    if let Some(token) = &next
        && !seen.insert(token.clone())
    {
        return Err(anyhow!(
            "error: server returned a repeated continue token; aborting list"
        ));
    }
    Ok(next)
}

#[cfg(test)]
mod exec_plugin_tests {
    use super::*;
    #[test]
    fn stdout_eof_before_exit_is_not_dropped() {
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "printf credential; exec 1>&-; sleep 0.3"])
            .stdout(std::process::Stdio::piped());
        let out = run_exec_plugin(&mut cmd, "sh", Some(std::time::Duration::from_secs(5))).unwrap();
        assert_eq!(out, b"credential");
    }
}
