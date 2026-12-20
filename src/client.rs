// SPDX-License-Identifier: Apache-2.0
//! Kubernetes client: a thin generic layer over kube-rs raw requests.
//!
//! Everything is dynamic JSON (`serde_json::Value`) keyed by GVR, which is
//! what makes CRDs and new API groups work without codegen. Auth, TLS,
//! exec credential plugins and cloud auth come from kube-rs config loading.

use anyhow::{Context, Result, anyhow};
use http::{Method, Request};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::{Client, Config};
use serde::Deserialize;
use serde_json::Value;

use crate::cli::Cli;
use crate::resource::{Gvr, encode_segment};

/// Consistent User-Agent for audit-log attribution across all tools.
pub(crate) fn user_agent() -> String {
    format!(
        "kube-oxide/{} ({}/{})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// Put the User-Agent on the kube config so kube-rs adds it
/// to every request through its service stack — including
/// websocket upgrade requests for exec/attach/port-forward,
/// which are built inside kube-rs and cannot take a manual
/// per-request header (#37). Manual headers would duplicate
/// (the layer extends), so this is the only place it is set.
fn set_user_agent_header(config: &mut Config) {
    config
        .headers
        .retain(|(name, _)| name != http::header::USER_AGENT);
    if let Ok(value) = http::HeaderValue::from_str(&user_agent()) {
        config.headers.push((http::header::USER_AGENT, value));
    }
}

/// Accept header for server-side table printing (`meta.k8s.io/v1`
/// Table, #54): the apiserver renders READY/STATUS/AGE/... itself,
/// so plain `get` downloads a fraction of the full object list.
/// Trailing `application/json` lets servers without Table support
/// answer with the plain list instead of 406.
pub(crate) const TABLE_ACCEPT: &str = "application/json;as=Table;v=v1;g=meta.k8s.io,\
    application/json;as=Table;v=v1beta1;g=meta.k8s.io,application/json";

/// Accept header for aggregated discovery (KEP-3352): every group in
/// one `/apis` response instead of a round trip per group (#54).
/// Trailing `application/json` lets older servers answer with the
/// legacy APIGroupList, which we detect and fall back from.
pub(crate) const AGGREGATED_DISCOVERY_ACCEPT: &str = "application/json;g=apidiscovery.k8s.io;v=v2;as=APIGroupDiscoveryList,\
     application/json;g=apidiscovery.k8s.io;v=v2beta1;as=APIGroupDiscoveryList,\
     application/json";

/// How long a disk-cached discovery document stays fresh, matching
/// kubectl's cached-discovery TTL.
const DISCOVERY_CACHE_TTL_SECS: u64 = 600;

/// Largest single watch event accepted. A watch event is one
/// object; anything past this is a broken/hostile server, and
/// buffering it unbounded (the old `lines()` behavior) is an OOM
/// waiting for a newline that may never come. Exceeding it ends
/// the watch with an error, and callers relist.
pub(crate) const MAX_WATCH_EVENT_BYTES: usize = 16 * 1024 * 1024;
/// Largest single log line kept for the TUI/agent surfaces
/// (matches the caps those surfaces already applied after the
/// fact; now enforced before the line is buffered whole).
pub(crate) const MAX_LOG_LINE_BYTES: usize = 64 * 1024;
/// Largest single log line kept for CLI `logs`/`stern` output:
/// generous for structured JSON logs, still bounded.
pub const MAX_CLI_LOG_LINE_BYTES: usize = 1024 * 1024;

/// What to do when a line exceeds its cap: watch events are
/// machine-read, so an oversized one is an error (relist);
/// log lines are human-read, so truncate and keep following.
#[derive(Clone, Copy, PartialEq)]
enum LineCap {
    Error,
    Truncate,
}

/// Split a byte stream into lines, never buffering more than
/// `max + one read chunk` for a single line. Replaces
/// `AsyncBufReadExt::lines()`, which accumulates until newline
/// with no bound. Invalid UTF-8 is lossy-decoded (log output);
/// for watch JSON that surfaces as a parse failure / relist,
/// same as the old UTF-8 error ending the stream.
fn capped_lines<R>(
    reader: R,
    max: usize,
    cap: LineCap,
) -> impl futures::Stream<Item = std::io::Result<String>> + Send + Unpin + 'static
where
    R: futures::io::AsyncRead + Send + Unpin + 'static,
{
    struct State<R> {
        reader: R,
        /// Bytes of the current line not yet emitted (<= max + chunk).
        buf: Vec<u8>,
        /// `buf[..scanned]` is known to contain no newline, so a
        /// long line is not rescanned from the start per chunk.
        scanned: usize,
        /// Discarding the rest of an over-cap (truncated) line.
        discarding: bool,
        done: bool,
        max: usize,
        cap: LineCap,
    }
    fn emit(bytes: &[u8], truncated: bool, max: usize) -> String {
        const MARKER: &str = "…[truncated]";
        let mut line = String::from_utf8_lossy(bytes).into_owned();
        if line.ends_with('\r') {
            line.pop();
        }
        if truncated {
            // Keep the whole emitted line within the cap so
            // downstream per-line caps don't cut the marker off.
            while line.len() + MARKER.len() > max {
                line.pop();
            }
            line.push_str(MARKER);
        }
        line
    }
    let state = State {
        reader,
        buf: Vec::new(),
        scanned: 0,
        discarding: false,
        done: false,
        max,
        cap,
    };
    // Boxed so the stream is Unpin for `StreamExt::next` callers.
    Box::pin(futures::stream::unfold(state, |mut st| async move {
        use futures::io::AsyncReadExt;
        loop {
            if st.done {
                return None;
            }
            if let Some(pos) = st.buf[st.scanned..].iter().position(|b| *b == b'\n') {
                let end = st.scanned + pos;
                let line: Vec<u8> = st.buf.drain(..=end).collect();
                st.scanned = 0;
                if st.discarding {
                    st.discarding = false;
                    continue;
                }
                let line = &line[..line.len() - 1];
                if line.len() > st.max {
                    match st.cap {
                        LineCap::Error => {
                            st.done = true;
                            return Some((
                                Err(std::io::Error::new(
                                    std::io::ErrorKind::InvalidData,
                                    format!("line exceeds {} byte cap; aborting stream", st.max),
                                )),
                                st,
                            ));
                        }
                        LineCap::Truncate => {
                            return Some((Ok(emit(&line[..st.max], true, st.max)), st));
                        }
                    }
                }
                return Some((Ok(emit(line, false, st.max)), st));
            }
            st.scanned = st.buf.len();
            if st.discarding {
                // No newline in this chunk either; drop it whole.
                st.buf.clear();
                st.scanned = 0;
            } else if st.buf.len() > st.max {
                match st.cap {
                    LineCap::Error => {
                        st.done = true;
                        return Some((
                            Err(std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                format!("line exceeds {} byte cap; aborting stream", st.max),
                            )),
                            st,
                        ));
                    }
                    LineCap::Truncate => {
                        let head: Vec<u8> = st.buf.drain(..st.max).collect();
                        st.buf.clear();
                        st.scanned = 0;
                        st.discarding = true;
                        return Some((Ok(emit(&head, true, st.max)), st));
                    }
                }
            }
            let mut chunk = [0u8; 8192];
            match st.reader.read(&mut chunk).await {
                Ok(0) => {
                    st.done = true;
                    if st.discarding || st.buf.is_empty() {
                        return None;
                    }
                    let line = std::mem::take(&mut st.buf);
                    return Some((Ok(emit(&line, false, st.max)), st));
                }
                Ok(n) => st.buf.extend_from_slice(&chunk[..n]),
                Err(e) => {
                    st.done = true;
                    return Some((Err(e), st));
                }
            }
        }
    }))
}

/// Oldest stale entry served when a refetch fails. Beyond this a
/// (possibly planted or long-obsolete) mapping of names to GVRs
/// is not trusted over an honest connection error.
const DISCOVERY_CACHE_MAX_STALE_SECS: u64 = 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq)]
pub struct TableColumn {
    pub name: String,
    /// 0 = always shown; >0 = wide-only (`-o wide`).
    pub priority: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableRow {
    pub cells: Vec<String>,
    /// From the row's PartialObjectMetadata, when the server sent it.
    pub name: String,
    pub namespace: String,
    pub labels: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableData {
    pub columns: Vec<TableColumn>,
    pub rows: Vec<TableRow>,
}

/// Result of a table request: the server-rendered Table, or the
/// plain JSON objects when the server ignored/rejected `as=Table`
/// (fallback rendering client-side, as before #54).
#[derive(Clone, Debug)]
pub enum TableResult {
    Table(TableData),
    Objects(Vec<Value>),
}

/// One discovered API resource, including non-listable create-only
/// resources (`bindings`, `tokenreviews`, ...) that
/// `kubectl api-resources` shows but list-based callers must skip.
#[derive(Clone, Debug, PartialEq)]
pub struct DiscoveredResource {
    pub gvr: Gvr,
    pub namespaced: bool,
    pub kind: String,
    pub shortnames: Vec<String>,
    pub verbs: Vec<String>,
    /// Discovery categories (`all`, ...) for
    /// `api-resources --categories` / wide CATEGORIES.
    pub categories: Vec<String>,
    /// Discovery singular name (`pod`), for
    /// `api-resources -o json|yaml`; may be empty.
    pub singular_name: String,
}

#[derive(Clone)]
pub struct KubeClient {
    client: Client,
    pub context_name: String,
    pub cluster_url: String,
    pub default_namespace: String,
    pub kubeconfig_path: Option<String>,
}

pub struct ContextInfo {
    pub name: String,
    pub cluster: String,
    pub user: String,
    pub namespace: String,
    pub current: bool,
}

/// List contexts from the kubeconfig file(s), for the contexts view.
pub(crate) fn list_contexts(cli: &Cli) -> Vec<ContextInfo> {
    let mut out = Vec::new();
    for path in crate::util::kubeconfig_paths(cli.kubeconfig.as_deref()) {
        let Ok(kc) = Kubeconfig::read_from(&path) else {
            continue;
        };
        let current = kc.current_context.clone().unwrap_or_default();
        for named in &kc.contexts {
            let ctx = named.context.clone().unwrap_or_default();
            out.push(ContextInfo {
                name: named.name.clone(),
                cluster: ctx.cluster.clone(),
                user: ctx.user.clone().unwrap_or_default(),
                namespace: ctx.namespace.clone().unwrap_or_default(),
                current: named.name == current,
            });
        }
    }
    out
}

/// Run a kubeconfig exec credential plugin exactly once and fold the
/// result into the config. kube-rs otherwise invokes it repeatedly
/// while building the client (auth layer + TLS identity), which is
/// ~1s+ per extra `aws eks get-token` run (issue #8).
/// Trade-off: the token is not auto-refreshed on expiry in a
/// long-running process; restart/reconnect after it expires.
/// Non-interactive exec plugins get this long to produce a
/// credential; a hung plugin must not hang every command forever.
/// Interactive plugins (a human may be typing a login/MFA
/// prompt) get the longer cap below — generous, but still
/// bounded: the default `IfAvailable` mode with a terminal is
/// the common case, and exempting it would leave the usual
/// invocation with no timeout at all.
const EXEC_PLUGIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const EXEC_PLUGIN_INTERACTIVE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// Run an exec credential plugin, returning stdout capped at
/// 1 MiB (an ExecCredential is a token or a PEM pair; anything
/// larger is a runaway/malicious plugin, not a credential).
/// With `timeout`, the child is killed on expiry. Stdout is read
/// on a side thread so a plugin that never closes stdout (or
/// never exits) is still bounded by the deadline; the reader
/// thread is detached rather than joined on the kill path, since
/// a grandchild inheriting the pipe could otherwise keep it —
/// and us — blocked past the deadline.
fn run_exec_plugin(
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
        if let (Some(bytes), Some(status)) = (stdout.take(), status) {
            if !status.success() {
                return Err(anyhow!(
                    "auth exec command '{command}' failed with status {status}"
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
                "auth exec command '{command}' timed out after {:?} and was killed",
                timeout.unwrap_or_default()
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn resolve_exec_auth_once(config: &mut Config) -> Result<()> {
    let Some(exec) = config.auth_info.exec.take() else {
        return Ok(());
    };
    // Explicit token / client cert already wins; don't run the plugin.
    if config.auth_info.token.is_some()
        || config.auth_info.client_certificate_data.is_some()
        || config.auth_info.client_certificate.is_some()
    {
        return Ok(());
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
        let info = serde_json::json!({
            "kind": "ExecCredential",
            "apiVersion": exec.api_version.clone().unwrap_or_else(|| "client.authentication.k8s.io/v1".into()),
            "spec": {"cluster": {"server": crate::util::strip_url_userinfo(server)}}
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
        Some(kube::config::ExecInteractiveMode::Always) => true,
        _ => std::io::stdin().is_terminal(),
    };
    cmd.stdin(if interactive {
        std::process::Stdio::inherit()
    } else {
        std::process::Stdio::null()
    });
    cmd.stderr(std::process::Stdio::inherit());
    cmd.stdout(std::process::Stdio::piped());
    let timeout = Some(if interactive {
        EXEC_PLUGIN_INTERACTIVE_TIMEOUT
    } else {
        EXEC_PLUGIN_TIMEOUT
    });
    let stdout = run_exec_plugin(&mut cmd, &command, timeout)?;
    let cred: Value = serde_json::from_slice(&stdout)
        .map_err(|e| anyhow!("failed to parse exec credential output: {e}"))?;
    if let Some(kind) = cred.get("kind").and_then(Value::as_str)
        && kind != "ExecCredential"
    {
        return Err(anyhow!(
            "exec-plugin response kind \"{kind}\" is not ExecCredential"
        ));
    }
    if let (Some(want), Some(got)) = (
        exec.api_version.as_deref(),
        cred.get("apiVersion").and_then(Value::as_str),
    ) && want != got
    {
        return Err(anyhow!(
            "exec-plugin response apiVersion \"{got}\" does not match requested \"{want}\""
        ));
    }
    let status = cred
        .get("status")
        .ok_or_else(|| anyhow!("exec-plugin response did not contain a status"))?;
    if let (Some(cert), Some(key)) = (
        status
            .get("clientCertificateData")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty()),
        status
            .get("clientKeyData")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty()),
    ) {
        // kubeconfig *-data fields are base64 PEM; ExecCredential
        // returns raw PEM, so encode to match.
        config.auth_info.client_certificate_data =
            Some(crate::util::base64_encode(cert.as_bytes()));
        config.auth_info.client_key_data = Some(crate::util::base64_encode(key.as_bytes()).into());
    } else if let Some(token) = status
        .get("token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        config.auth_info.token = Some(token.to_string().into());
    } else {
        return Err(anyhow!(
            "exec-plugin response contained neither token nor client certificate"
        ));
    }
    Ok(())
}

/// Load one kubeconfig file, or a colon-separated list merged
/// first-wins by entry name (kubectl semantics).
fn load_kubeconfig_files(path: &str) -> Result<Kubeconfig, kube::config::KubeconfigError> {
    let mut merged: Option<Kubeconfig> = None;
    for file in path.split(':').filter(|f| !f.is_empty()) {
        let kc = Kubeconfig::read_from(file)?;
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
                if base.current_context.is_none() {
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
fn parse_raw_method(method: &str) -> Result<Method> {
    Ok(match method {
        "GET" => Method::GET,
        "POST" => Method::POST,
        "PUT" => Method::PUT,
        "PATCH" => Method::PATCH,
        "DELETE" => Method::DELETE,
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
fn path_for_error(path: &str) -> String {
    crate::ui::clean_text(path.split('?').next().unwrap_or(path))
}

/// Advance a list `continue` token, rejecting repeats: a server
/// (or aggregated API) returning the same token forever would
/// otherwise loop until OOM.
fn advance_continue(
    seen: &mut std::collections::HashSet<String>,
    next: Option<String>,
) -> Result<Option<String>> {
    if let Some(token) = &next
        && !seen.insert(token.clone())
    {
        return Err(anyhow!(
            "error: server returned a repeated continue token; aborting list"
        ));
    }
    Ok(next)
}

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
        let mut config = match loaded {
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
            ),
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
        resolve_exec_auth_once(&mut config)?;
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
            kubeconfig_path: cli.kubeconfig.clone(),
        })
    }

    /// Build a client against an explicit URL (tests, mock apiserver).
    pub fn from_url(url: &str, namespace: &str) -> Result<Self> {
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
        set_user_agent_header(&mut config);
        let client = Client::try_from(config)?;
        Ok(Self {
            client,
            context_name: "test".into(),
            cluster_url: crate::util::strip_url_userinfo(url),
            default_namespace: namespace.to_string(),
            kubeconfig_path: None,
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

    async fn request_json(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        self.request_json_accept(method, path, body, "application/json")
            .await
    }

    async fn request_json_accept(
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

    async fn request_text_accept(&self, path: &str, accept: &str) -> Result<String> {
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

    fn list_path(
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: Option<&str>,
        field_selector: Option<&str>,
        cont: Option<&str>,
    ) -> String {
        let mut path = format!("{}?limit=1000", gvr.collection_path(namespace));
        if let Some(sel) = selector.filter(|s| !s.is_empty()) {
            path.push_str(&format!("&labelSelector={}", url_encode(sel)));
        }
        if let Some(sel) = field_selector.filter(|s| !s.is_empty()) {
            path.push_str(&format!("&fieldSelector={}", url_encode(sel)));
        }
        if let Some(token) = cont {
            path.push_str(&format!("&continue={}", url_encode(token)));
        }
        path
    }

    /// Paginated plain-JSON list with selectors (Table fallback).
    async fn list_json(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: Option<&str>,
        field_selector: Option<&str>,
    ) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        let mut cont: Option<String> = None;
        let mut seen_cont = std::collections::HashSet::new();
        loop {
            let path = Self::list_path(gvr, namespace, selector, field_selector, cont.as_deref());
            let doc = self.request_json(Method::GET, &path, None).await?;
            if let Some(page) = doc.get("items").and_then(Value::as_array) {
                items.extend(page.iter().cloned());
            }
            cont = advance_continue(&mut seen_cont, ListPage::parse(&doc).cont())?;
            if cont.is_none() {
                break;
            }
        }
        Ok(items)
    }

    /// List as a server-rendered `meta.k8s.io/v1` Table (#54).
    /// Selectors go to the server, like kubectl. Falls back to the
    /// plain JSON list when the server ignores `as=Table` (answers
    /// with a list) or rejects it (406, e.g. some aggregated APIs).
    pub async fn list_table(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: Option<&str>,
        field_selector: Option<&str>,
    ) -> Result<TableResult> {
        let mut table: Option<TableData> = None;
        let mut objects: Option<Vec<Value>> = None;
        let mut cont: Option<String> = None;
        let mut seen_cont = std::collections::HashSet::new();
        loop {
            let path = Self::list_path(gvr, namespace, selector, field_selector, cont.as_deref());
            let text = match self.request_text_accept(&path, TABLE_ACCEPT).await {
                Ok(text) => text,
                Err(e) if is_table_unsupported(&e) => {
                    return Ok(TableResult::Objects(
                        self.list_json(gvr, namespace, selector, field_selector)
                            .await?,
                    ));
                }
                Err(e) => return Err(e),
            };
            let (page, next) = parse_table_page(&text)?;
            match page {
                TableResult::Table(page) if objects.is_none() => match &mut table {
                    Some(acc) => acc.rows.extend(page.rows),
                    None => table = Some(page),
                },
                TableResult::Objects(page) if table.is_none() => match &mut objects {
                    Some(acc) => acc.extend(page),
                    None => objects = Some(page),
                },
                // Mixed Table/JSON pages: restart as plain JSON.
                _ => {
                    return Ok(TableResult::Objects(
                        self.list_json(gvr, namespace, selector, field_selector)
                            .await?,
                    ));
                }
            }
            cont = advance_continue(&mut seen_cont, next)?;
            if cont.is_none() {
                break;
            }
        }
        Ok(match (table, objects) {
            (Some(table), _) => TableResult::Table(table),
            (_, Some(objects)) => TableResult::Objects(objects),
            _ => TableResult::Objects(Vec::new()),
        })
    }

    /// Single-object `get` as a server-rendered Table (#54), with
    /// the same JSON fallback as `list_table`. A 404 stays a 404.
    pub async fn get_table(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        name: &str,
    ) -> Result<TableResult> {
        let path = gvr.object_path(namespace, name);
        let text = match self.request_text_accept(&path, TABLE_ACCEPT).await {
            Ok(text) => text,
            Err(e) if is_table_unsupported(&e) => {
                return Ok(TableResult::Objects(vec![
                    self.get(gvr, namespace, name).await?,
                ]));
            }
            Err(e) => return Err(e),
        };
        Ok(parse_table_page(&text)?.0)
    }

    /// List a collection. `namespace: None` = cluster scope / all namespaces.
    pub async fn list(&self, gvr: &Gvr, namespace: Option<&str>) -> Result<Vec<Value>> {
        Ok(self.list_with_rv(gvr, namespace).await?.0)
    }

    /// List plus the collection resourceVersion, for starting a watch.
    pub async fn list_with_rv(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
    ) -> Result<(Vec<Value>, Option<String>)> {
        let mut items = Vec::new();
        let mut rv = None;
        let mut cont: Option<String> = None;
        let mut seen_cont = std::collections::HashSet::new();
        loop {
            let mut path = format!("{}?limit=1000", gvr.collection_path(namespace));
            if let Some(token) = &cont {
                path.push_str(&format!("&continue={}", url_encode(token)));
            }
            let doc = self.request_json(Method::GET, &path, None).await?;
            if rv.is_none() {
                rv = ListPage::parse(&doc).metadata.resource_version;
            }
            if let Some(page) = doc.get("items").and_then(Value::as_array) {
                items.extend(page.iter().cloned());
            }
            cont = advance_continue(&mut seen_cont, ListPage::parse(&doc).cont())?;
            if cont.is_none() {
                break;
            }
        }
        Ok((items, rv))
    }

    /// Watch a collection from a resourceVersion. Yields one
    /// JSON watch event per item
    /// (`{"type":"ADDED|MODIFIED|DELETED|ERROR",...}`), each
    /// capped at `MAX_WATCH_EVENT_BYTES`: an oversized event is
    /// an `Err` item ending the stream, and callers relist
    /// instead of buffering it unbounded.
    pub async fn watch_stream(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        resource_version: &str,
    ) -> Result<impl futures::Stream<Item = std::io::Result<String>> + Send + Unpin + 'static> {
        let path = format!(
            "{}?watch=true&resourceVersion={}&allowWatchBookmarks=true",
            gvr.collection_path(namespace),
            url_encode(resource_version)
        );
        let req = Request::builder()
            .method(Method::GET)
            .uri(&path)
            .header("accept", "application/json")
            .body(Vec::new())?;
        let stream = self
            .client
            .request_stream(req)
            .await
            .map_err(|e| anyhow!("watch {}: {e}", gvr.resource))?;
        Ok(capped_lines(stream, MAX_WATCH_EVENT_BYTES, LineCap::Error))
    }

    /// The underlying kube-rs client, for typed subresources (exec/attach).
    pub fn inner(&self) -> Client {
        self.client.clone()
    }

    pub async fn get(&self, gvr: &Gvr, namespace: Option<&str>, name: &str) -> Result<Value> {
        self.request_json(Method::GET, &gvr.object_path(namespace, name), None)
            .await
    }

    /// Paginated list following `continue` tokens; `query` is the
    /// selector parameter (already encoded), without limit/continue.
    async fn list_paginated(&self, base: &str, query: &str) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        let mut cont: Option<String> = None;
        let mut seen_cont = std::collections::HashSet::new();
        loop {
            let mut path = format!("{base}?{query}&limit=1000");
            if let Some(token) = &cont {
                path.push_str(&format!("&continue={}", url_encode(token)));
            }
            let doc = self.request_json(Method::GET, &path, None).await?;
            if let Some(page) = doc.get("items").and_then(Value::as_array) {
                items.extend(page.iter().cloned());
            }
            cont = advance_continue(&mut seen_cont, ListPage::parse(&doc).cont())?;
            if cont.is_none() {
                break;
            }
        }
        Ok(items)
    }

    /// List with a field selector (e.g. pods on a node, events for an object).
    pub async fn list_field_selector(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: &str,
    ) -> Result<Vec<Value>> {
        self.list_paginated(
            &gvr.collection_path(namespace),
            &format!("fieldSelector={}", url_encode(selector)),
        )
        .await
    }

    pub async fn list_label_selector(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: &str,
    ) -> Result<Vec<Value>> {
        self.list_paginated(
            &gvr.collection_path(namespace),
            &format!("labelSelector={}", url_encode(selector)),
        )
        .await
    }

    /// Create an object in a collection.
    pub async fn create(&self, gvr: &Gvr, namespace: Option<&str>, object: Value) -> Result<Value> {
        self.request_json(Method::POST, &gvr.collection_path(namespace), Some(object))
            .await
    }

    /// Force delete (grace period 0) — k9s "kill".
    pub async fn kill(&self, gvr: &Gvr, namespace: Option<&str>, name: &str) -> Result<()> {
        let body = serde_json::json!({
            "kind": "DeleteOptions",
            "apiVersion": "v1",
            "gracePeriodSeconds": 0,
            "propagationPolicy": "Background"
        });
        self.request_json(
            Method::DELETE,
            &gvr.object_path(namespace, name),
            Some(body),
        )
        .await?;
        Ok(())
    }

    /// Evict a pod (drain).
    pub async fn evict_pod(&self, namespace: &str, pod: &str) -> Result<()> {
        let body = serde_json::json!({
            "kind": "Eviction",
            "apiVersion": "policy/v1",
            "metadata": {"name": pod, "namespace": namespace}
        });
        let path = format!(
            "/api/v1/namespaces/{}/pods/{}/eviction",
            encode_segment(namespace),
            encode_segment(pod)
        );
        self.request_json(Method::POST, &path, Some(body)).await?;
        Ok(())
    }

    pub async fn delete(&self, gvr: &Gvr, namespace: Option<&str>, name: &str) -> Result<()> {
        let body = serde_json::json!({
            "kind": "DeleteOptions",
            "apiVersion": "v1",
            "propagationPolicy": "Background"
        });
        self.request_json(
            Method::DELETE,
            &gvr.object_path(namespace, name),
            Some(body),
        )
        .await?;
        Ok(())
    }

    /// Replace an object (edit flow). Caller supplies the full object
    /// including metadata.resourceVersion.
    pub async fn replace(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        name: &str,
        object: Value,
    ) -> Result<Value> {
        self.request_json(Method::PUT, &gvr.object_path(namespace, name), Some(object))
            .await
    }

    /// Strategic-merge style patch via JSON merge patch.
    pub async fn merge_patch(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        name: &str,
        patch: Value,
    ) -> Result<Value> {
        let req = Request::builder()
            .method(Method::PATCH)
            .uri(gvr.object_path(namespace, name))
            .header("accept", "application/json")
            .header("content-type", "application/merge-patch+json")
            .body(serde_json::to_vec(&patch)?)?;
        let value: Value = self.client.request(req).await?;
        Ok(value)
    }

    /// Pod logs (tail, one-shot) for TUI/agent surfaces: lines
    /// capped at `MAX_LOG_LINE_BYTES` and the whole body at
    /// 16 MiB, enforced while streaming rather than after
    /// buffering the response whole.
    pub async fn pod_logs(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        tail_lines: u32,
        previous: bool,
        since_seconds: Option<u64>,
    ) -> Result<String> {
        self.pod_logs_capped(
            namespace,
            pod,
            container,
            tail_lines,
            previous,
            since_seconds,
            false,
            MAX_LOG_LINE_BYTES,
            Some(16 * 1024 * 1024),
        )
        .await
    }

    /// Pod logs (tail, one-shot) for CLI output: lines capped at
    /// `MAX_CLI_LOG_LINE_BYTES`; total size is the caller's
    /// `--tail` choice, as with kubectl.
    #[allow(clippy::too_many_arguments)]
    pub async fn pod_logs_ts(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        tail_lines: u32,
        previous: bool,
        since_seconds: Option<u64>,
        timestamps: bool,
    ) -> Result<String> {
        self.pod_logs_capped(
            namespace,
            pod,
            container,
            tail_lines,
            previous,
            since_seconds,
            timestamps,
            MAX_CLI_LOG_LINE_BYTES,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn pod_logs_capped(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        tail_lines: u32,
        previous: bool,
        since_seconds: Option<u64>,
        timestamps: bool,
        max_line_bytes: usize,
        max_total_bytes: Option<usize>,
    ) -> Result<String> {
        use futures::StreamExt;
        let mut path = format!(
            "/api/v1/namespaces/{}/pods/{}/log?tailLines={tail_lines}&timestamps={timestamps}",
            encode_segment(namespace),
            encode_segment(pod)
        );
        if let Some(c) = container {
            path.push_str(&format!("&container={}", url_encode(c)));
        }
        if previous {
            path.push_str("&previous=true");
        }
        if let Some(since) = since_seconds {
            path.push_str(&format!("&sinceSeconds={since}"));
        }
        let req = Request::builder()
            .method(Method::GET)
            .uri(&path)
            .header("accept", "application/json")
            .body(Vec::new())?;
        let stream = self
            .client
            .request_stream(req)
            .await
            .map_err(|e| anyhow!("logs {namespace}/{pod}: {e}"))?;
        let mut lines = capped_lines(stream, max_line_bytes, LineCap::Truncate);
        let mut text = String::new();
        while let Some(line) = lines.next().await {
            let line = line.map_err(|e| anyhow!("logs {namespace}/{pod}: {e}"))?;
            if let Some(max_total) = max_total_bytes
                && text.len() + line.len() + 1 > max_total
            {
                text.push_str("…[log output truncated]\n");
                break;
            }
            text.push_str(&line);
            text.push('\n');
        }
        Ok(text)
    }

    /// Streaming pod logs (follow). Lines arrive as they are
    /// written, each truncated at `max_line_bytes` (see
    /// `MAX_LOG_LINE_BYTES` / `MAX_CLI_LOG_LINE_BYTES`) instead
    /// of being buffered until a newline however far away.
    #[allow(clippy::too_many_arguments)]
    pub async fn pod_logs_stream(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        tail_lines: u32,
        timestamps: bool,
        since_seconds: Option<u64>,
        max_line_bytes: usize,
    ) -> Result<impl futures::Stream<Item = std::io::Result<String>> + Send + Unpin + 'static> {
        let mut path = format!(
            "/api/v1/namespaces/{}/pods/{}/log?follow=true&tailLines={tail_lines}&timestamps={timestamps}",
            encode_segment(namespace),
            encode_segment(pod)
        );
        if let Some(c) = container {
            path.push_str(&format!("&container={}", url_encode(c)));
        }
        if let Some(since) = since_seconds {
            path.push_str(&format!("&sinceSeconds={since}"));
        }
        let req = Request::builder()
            .method(Method::GET)
            .uri(&path)
            .header("accept", "application/json")
            .body(Vec::new())?;
        let stream = self
            .client
            .request_stream(req)
            .await
            .map_err(|e| anyhow!("logs {namespace}/{pod}: {e}"))?;
        Ok(capped_lines(stream, max_line_bytes, LineCap::Truncate))
    }

    /// Exec a shell in a pod container (interactive TTY).
    pub async fn exec_shell(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
    ) -> Result<kube::api::AttachedProcess> {
        use k8s_openapi::api::core::v1::Pod;
        use kube::api::{Api, AttachParams};
        let pods: Api<Pod> = Api::namespaced(self.client.clone(), namespace);
        let params = AttachParams {
            container: container.map(|c| c.to_string()),
            stdin: true,
            stdout: true,
            stderr: false, // tty merges stderr into stdout
            tty: true,
            ..AttachParams::default()
        };
        // k9s tries bash then sh; a single sh -c keeps it one round trip.
        let attached = pods
            .exec(
                pod,
                vec![
                    "/bin/sh".to_string(),
                    "-c".to_string(),
                    "command -v bash >/dev/null && exec bash || exec sh".to_string(),
                ],
                &params,
            )
            .await
            .map_err(|e| anyhow!("exec {namespace}/{pod}: {e}"))?;
        Ok(attached)
    }

    /// Exec an arbitrary command in a pod container.
    pub async fn exec_command(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        command: &[String],
        tty: bool,
    ) -> Result<kube::api::AttachedProcess> {
        use k8s_openapi::api::core::v1::Pod;
        use kube::api::{Api, AttachParams};
        let pods: Api<Pod> = Api::namespaced(self.client.clone(), namespace);
        let params = AttachParams {
            container: container.map(|c| c.to_string()),
            stdin: true,
            stdout: true,
            stderr: !tty, // tty merges stderr into stdout
            tty,
            ..AttachParams::default()
        };
        let attached = pods
            .exec(pod, command.to_vec(), &params)
            .await
            .map_err(|e| anyhow!("exec {namespace}/{pod}: {e}"))?;
        Ok(attached)
    }

    /// Attach to a pod container's main process (interactive TTY).
    pub async fn attach(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
    ) -> Result<kube::api::AttachedProcess> {
        use k8s_openapi::api::core::v1::Pod;
        use kube::api::{Api, AttachParams};
        let pods: Api<Pod> = Api::namespaced(self.client.clone(), namespace);
        let params = AttachParams {
            container: container.map(|c| c.to_string()),
            stdin: true,
            stdout: true,
            stderr: false, // tty merges stderr into stdout
            tty: true,
            ..AttachParams::default()
        };
        let attached = pods
            .attach(pod, &params)
            .await
            .map_err(|e| anyhow!("attach {namespace}/{pod}: {e}"))?;
        Ok(attached)
    }

    /// Open a port-forward stream to a pod port.
    pub async fn portforward(
        &self,
        namespace: &str,
        pod: &str,
        port: u16,
    ) -> Result<kube::api::Portforwarder> {
        use k8s_openapi::api::core::v1::Pod;
        use kube::api::Api;
        let pods: Api<Pod> = Api::namespaced(self.client.clone(), namespace);
        let forwarder = pods
            .portforward(pod, &[port])
            .await
            .map_err(|e| anyhow!("port-forward {namespace}/{pod}:{port}: {e}"))?;
        Ok(forwarder)
    }

    /// Pod/node metrics from metrics-server, keyed by "namespace/name"
    /// (pods) or "name" (nodes) -> (cpu, memory) display strings.
    /// Per-container pod metrics: (ns, pod, container, cpu, mem).
    pub async fn metrics_containers(
        &self,
        namespace: Option<&str>,
    ) -> Vec<(String, String, String, String, String)> {
        let gvr = Gvr::new("metrics.k8s.io", "v1beta1", "pods");
        let mut out = Vec::new();
        let Ok(items) = self.list(&gvr, namespace).await else {
            return out;
        };
        for item in items {
            let pod = item
                .pointer("/metadata/name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let ns = item
                .pointer("/metadata/namespace")
                .and_then(Value::as_str)
                .unwrap_or("");
            if let Some(containers) = item.get("containers").and_then(Value::as_array) {
                for c in containers {
                    out.push((
                        ns.to_string(),
                        pod.to_string(),
                        c.get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        format_cpu_millis(crate::util::parse_cpu_millis(
                            c.pointer("/usage/cpu")
                                .and_then(Value::as_str)
                                .unwrap_or("0"),
                        )),
                        format_memory(crate::util::parse_memory_bytes(
                            c.pointer("/usage/memory")
                                .and_then(Value::as_str)
                                .unwrap_or("0"),
                        )),
                    ));
                }
            }
        }
        out.sort();
        out
    }

    pub async fn metrics(
        &self,
        kind: &str,
        namespace: Option<&str>,
    ) -> std::collections::HashMap<String, (String, String)> {
        let gvr = Gvr::new("metrics.k8s.io", "v1beta1", kind);
        let mut out = std::collections::HashMap::new();
        let Ok(items) = self.list(&gvr, namespace).await else {
            return out;
        };
        for item in items {
            let name = item
                .pointer("/metadata/name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let ns = item
                .pointer("/metadata/namespace")
                .and_then(Value::as_str)
                .unwrap_or("");
            let key = if ns.is_empty() {
                name
            } else {
                format!("{ns}/{name}")
            };
            let (cpu, mem) = if kind == "pods" {
                let mut cpu_m = 0.0;
                let mut mem_b = 0.0;
                if let Some(containers) = item.get("containers").and_then(Value::as_array) {
                    for c in containers {
                        cpu_m += crate::util::parse_cpu_millis(
                            c.pointer("/usage/cpu")
                                .and_then(Value::as_str)
                                .unwrap_or("0"),
                        );
                        mem_b += crate::util::parse_memory_bytes(
                            c.pointer("/usage/memory")
                                .and_then(Value::as_str)
                                .unwrap_or("0"),
                        );
                    }
                }
                (format_cpu_millis(cpu_m), format_memory(mem_b))
            } else {
                (
                    format_cpu_millis(crate::util::parse_cpu_millis(
                        item.pointer("/usage/cpu")
                            .and_then(Value::as_str)
                            .unwrap_or("0"),
                    )),
                    format_memory(crate::util::parse_memory_bytes(
                        item.pointer("/usage/memory")
                            .and_then(Value::as_str)
                            .unwrap_or("0"),
                    )),
                )
            };
            out.insert(key, (cpu, mem));
        }
        out
    }

    pub async fn server_version(&self) -> Result<String> {
        let doc = self.request_json(Method::GET, "/version", None).await?;
        Ok(doc
            .get("gitVersion")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_string())
    }

    /// API discovery: every (gvr, namespaced, kind) the apiserver serves.
    /// Used to resolve CRDs and anything outside the built-in registry.
    /// All served group-versions (kubectl api-versions), including
    /// non-preferred versions and groups with no listable resources.
    pub async fn api_versions(&self) -> Result<Vec<String>> {
        let mut out = vec!["v1".to_string()];
        let groups = self.request_json(Method::GET, "/apis", None).await?;
        if let Some(groups) = groups.get("groups").and_then(Value::as_array) {
            for group in groups {
                let name = group.get("name").and_then(Value::as_str).unwrap_or("");
                if let Some(versions) = group.get("versions").and_then(Value::as_array) {
                    for version in versions {
                        if let Some(v) = version.get("version").and_then(Value::as_str) {
                            out.push(format!("{name}/{v}"));
                        }
                    }
                }
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// Listable resources only, as (gvr, namespaced, kind): what
    /// resolve/tree/TUI callers can actually list. Non-listable
    /// create-only resources are in `discover_resources`.
    pub async fn discover(&self) -> Result<Vec<(Gvr, bool, String)>> {
        Ok(self
            .discover_resources()
            .await?
            .into_iter()
            .filter(|r| r.verbs.iter().any(|v| v == "list"))
            .map(|r| (r.gvr, r.namespaced, r.kind))
            .collect())
    }

    /// Every served resource at each group's preferred version,
    /// including non-listable create-only ones (`bindings`,
    /// `tokenreviews`, ...) with their shortnames (#54).
    ///
    /// One aggregated-discovery request when the server supports
    /// it; otherwise the legacy per-group walk. No disk cache —
    /// see `discover_resources_cached`.
    pub async fn discover_resources(&self) -> Result<Vec<DiscoveredResource>> {
        if let Ok(doc) = self
            .request_json_accept(Method::GET, "/apis", None, AGGREGATED_DISCOVERY_ACCEPT)
            .await
        {
            let mut out = parse_aggregated_discovery(&doc);
            if !out.is_empty() {
                if !out.iter().any(|r| r.gvr.group.is_empty()) {
                    // Some servers serve core only at /api.
                    if let Ok(core) = self
                        .request_json_accept(Method::GET, "/api", None, AGGREGATED_DISCOVERY_ACCEPT)
                        .await
                    {
                        out.extend(parse_aggregated_discovery(&core));
                    }
                }
                if !out.iter().any(|r| r.gvr.group.is_empty())
                    && let Ok(doc) = self.request_json(Method::GET, "/api/v1", None).await
                {
                    collect_discovery(&doc, "", "v1", &mut out);
                }
                dedupe_discovered(&mut out);
                return Ok(out);
            }
        }
        self.discover_legacy().await
    }

    /// `discover_resources` behind the on-disk discovery cache
    /// (`~/.kube/cache/discovery/`, 10-minute TTL like kubectl).
    /// `use_cache=false` (`api-resources --cached=false`) always
    /// refetches. A stale cache entry is served when the refetch
    /// fails, so `api-resources` still works against a dead cluster.
    /// `KUBE_OXIDE_CACHE_DIR` overrides the cache directory;
    /// `KUBE_OXIDE_DISCOVERY_CACHE=off` disables the cache.
    pub async fn discover_resources_cached(
        &self,
        use_cache: bool,
    ) -> Result<Vec<DiscoveredResource>> {
        let disabled = std::env::var("KUBE_OXIDE_DISCOVERY_CACHE")
            .map(|v| matches!(v.as_str(), "off" | "0" | "false" | "no"))
            .unwrap_or(false);
        if !use_cache || disabled {
            return self.discover_resources().await;
        }
        let Some(path) = discovery_cache_path(&self.cluster_url, &self.context_name) else {
            return self.discover_resources().await;
        };
        let cached = read_discovery_cache(&path, &self.cluster_url, &self.context_name);
        if let Some((fetched_at, resources)) = &cached
            && discovery_cache_fresh(*fetched_at, now_unix_secs())
        {
            return Ok(resources.clone());
        }
        match self.discover_resources().await {
            Ok(resources) => {
                let _ = write_discovery_cache(
                    &path,
                    &self.cluster_url,
                    &self.context_name,
                    now_unix_secs(),
                    &resources,
                );
                Ok(resources)
            }
            Err(e) => match cached {
                Some((fetched_at, resources))
                    if fetched_at <= now_unix_secs()
                        && now_unix_secs() - fetched_at <= DISCOVERY_CACHE_MAX_STALE_SECS =>
                {
                    Ok(resources)
                }
                _ => Err(e),
            },
        }
    }

    /// Legacy discovery: `/api/v1` plus one request per group at
    /// its preferred version. Kept for servers without aggregated
    /// discovery; includes non-listable resources and shortnames.
    async fn discover_legacy(&self) -> Result<Vec<DiscoveredResource>> {
        let mut out = Vec::new();
        // Core group.
        if let Ok(doc) = self.request_json(Method::GET, "/api/v1", None).await {
            collect_discovery(&doc, "", "v1", &mut out);
        }
        // Named groups: preferred version of each.
        let groups = self.request_json(Method::GET, "/apis", None).await?;
        if let Some(groups) = groups.get("groups").and_then(Value::as_array) {
            for group in groups {
                let name = group.get("name").and_then(Value::as_str).unwrap_or("");
                if name.is_empty() {
                    continue;
                }
                // #75: all versions, preferred first, dedupe by resource
                let mut versions: Vec<String> = Vec::new();
                if let Some(pref) = group
                    .pointer("/preferredVersion/version")
                    .and_then(Value::as_str)
                {
                    versions.push(pref.to_string());
                }
                if let Some(vs) = group.get("versions").and_then(Value::as_array) {
                    for v in vs {
                        if let Some(ver) = v.get("version").and_then(Value::as_str)
                            && !versions.iter().any(|x| x == ver)
                        {
                            versions.push(ver.to_string());
                        }
                    }
                }
                let mut seen_res: std::collections::HashSet<String> = out
                    .iter()
                    .filter(|r| r.gvr.group == name)
                    .map(|r| r.gvr.resource.clone())
                    .collect();
                for version in versions {
                    let path = format!(
                        "/apis/{}/{}",
                        encode_segment(name),
                        encode_segment(&version)
                    );
                    if let Ok(doc) = self.request_json(Method::GET, &path, None).await {
                        let mut tmp = Vec::new();
                        collect_discovery(&doc, name, &version, &mut tmp);
                        for r in tmp {
                            if seen_res.insert(r.gvr.resource.clone()) {
                                out.push(r);
                            }
                        }
                    }
                }
            }
        }
        dedupe_discovered(&mut out);
        Ok(out)
    }
}

fn str_vec(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|v| {
            v.iter()
                .filter_map(Value::as_str)
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// Parse an `apidiscovery.k8s.io/v2` APIGroupDiscoveryList.
/// Versions are in preference order; walk all of them, keeping the
/// first (most preferred) version defining each resource name in
/// the group — multi-version CRDs serve some resources only in a
/// non-preferred version (#67). Returns empty for any other
/// document kind (legacy fallback).
fn parse_aggregated_discovery(doc: &Value) -> Vec<DiscoveredResource> {
    let mut out = Vec::new();
    if doc.get("kind").and_then(Value::as_str) != Some("APIGroupDiscoveryList") {
        return out;
    }
    let Some(items) = doc.get("items").and_then(Value::as_array) else {
        return out;
    };
    for item in items {
        let group = item
            .pointer("/metadata/name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let Some(versions) = item.get("versions").and_then(Value::as_array) else {
            continue;
        };
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for version in versions {
            let Some(resources) = version.get("resources").and_then(Value::as_array) else {
                continue;
            };
            if resources.is_empty() {
                continue;
            }
            let version_name = version.get("version").and_then(Value::as_str).unwrap_or("");
            if version_name.is_empty() {
                continue;
            }
            for res in resources {
                let name = res.get("resource").and_then(Value::as_str).unwrap_or("");
                // Skip subresources (pods/log, deployments/scale, ...)
                // and resources an earlier (preferred) version of
                // this group already defined.
                if name.is_empty()
                    || name.contains('/')
                    || str_vec(res.get("verbs")).is_empty()
                    || !seen.insert(name)
                {
                    continue;
                }
                out.push(DiscoveredResource {
                    gvr: Gvr::new(group, version_name, name),
                    namespaced: res.get("scope").and_then(Value::as_str) == Some("Namespaced"),
                    kind: res
                        .pointer("/responseKind/kind")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    shortnames: str_vec(res.get("shortNames")),
                    verbs: str_vec(res.get("verbs")),
                    categories: str_vec(res.get("categories")),
                    singular_name: res
                        .get("singularResource")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
    }
    out
}

fn collect_discovery(doc: &Value, group: &str, version: &str, out: &mut Vec<DiscoveredResource>) {
    let Some(resources) = doc.get("resources").and_then(Value::as_array) else {
        return;
    };
    for res in resources {
        let name = res.get("name").and_then(Value::as_str).unwrap_or("");
        // Skip subresources (pods/log, deployments/scale, ...).
        // Non-listable resources stay: api-resources shows them.
        if name.is_empty() || name.contains('/') || str_vec(res.get("verbs")).is_empty() {
            continue;
        }
        out.push(DiscoveredResource {
            gvr: Gvr::new(group, version, name),
            namespaced: res
                .get("namespaced")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            kind: res
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            shortnames: str_vec(res.get("shortNames")),
            verbs: str_vec(res.get("verbs")),
            categories: str_vec(res.get("categories")),
            singular_name: res
                .get("singularName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        });
    }
}

fn dedupe_discovered(out: &mut Vec<DiscoveredResource>) {
    let mut seen = std::collections::HashSet::new();
    out.retain(|r| {
        seen.insert((
            r.gvr.group.clone(),
            r.gvr.version.clone(),
            r.gvr.resource.clone(),
        ))
    });
}

// ---- server-side Table parsing ----

#[derive(Deserialize, Default)]
struct TableDoc {
    #[serde(default)]
    kind: String,
    #[serde(default, rename = "columnDefinitions")]
    columns: Vec<TableColumnDoc>,
    #[serde(default)]
    rows: Vec<TableRowDoc>,
    #[serde(default)]
    metadata: TableMetaDoc,
}

#[derive(Deserialize)]
struct TableColumnDoc {
    name: String,
    #[serde(default)]
    priority: i64,
}

#[derive(Deserialize, Default)]
struct TableRowDoc {
    #[serde(default)]
    cells: Vec<Value>,
    #[serde(default)]
    object: Option<PartialObjectDoc>,
}

#[derive(Deserialize, Default)]
struct PartialObjectDoc {
    #[serde(default)]
    metadata: ObjectMetaDoc,
}

#[derive(Deserialize, Default)]
struct ObjectMetaDoc {
    #[serde(default)]
    name: String,
    #[serde(default)]
    namespace: String,
    #[serde(default)]
    labels: std::collections::BTreeMap<String, String>,
}

#[derive(Deserialize, Default)]
struct TableMetaDoc {
    #[serde(default, rename = "continue")]
    cont: Option<String>,
}

fn is_table_unsupported(err: &anyhow::Error) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("406") || msg.contains("notacceptable") || msg.contains("not acceptable")
}

fn table_cell_string(cell: &Value) -> String {
    match cell {
        Value::String(s) => s.clone(),
        Value::Null => "<none>".to_string(),
        other => other.to_string(),
    }
}

/// Typed list-page metadata (continue token + resourceVersion)
/// instead of pointer-walking the page Value (#84 hot path:
/// every paginated list page).
#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct ListPage {
    metadata: ListPageMeta,
}

#[derive(serde::Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct ListPageMeta {
    #[serde(rename = "continue")]
    cont: Option<String>,
    resource_version: Option<String>,
}

impl ListPage {
    fn parse(doc: &Value) -> Self {
        serde_json::from_value(doc.clone()).unwrap_or_default()
    }
    fn cont(&self) -> Option<String> {
        self.metadata.cont.clone().filter(|s| !s.is_empty())
    }
}

/// Parse one Table (or plain-list/object fallback) response page.
/// Typed deserialization keeps only columns, cells, and row
/// metadata — the memory win over full objects is the point (#54).
fn parse_table_page(text: &str) -> Result<(TableResult, Option<String>)> {
    let doc: TableDoc =
        serde_json::from_str(text).map_err(|e| anyhow!("parsing table response: {e}"))?;
    if doc.kind == "Table" && !doc.columns.is_empty() {
        let cont = doc.metadata.cont.filter(|s| !s.is_empty());
        let table = TableData {
            columns: doc
                .columns
                .into_iter()
                .map(|c| TableColumn {
                    name: c.name,
                    priority: c.priority,
                })
                .collect(),
            rows: doc
                .rows
                .into_iter()
                .map(|row| {
                    let meta = row.object.map(|o| o.metadata).unwrap_or_default();
                    TableRow {
                        cells: row.cells.iter().map(table_cell_string).collect(),
                        name: meta.name,
                        namespace: meta.namespace,
                        labels: meta.labels.into_iter().collect(),
                    }
                })
                .collect(),
        };
        return Ok((TableResult::Table(table), cont));
    }
    // Server ignored as=Table: plain list or single object.
    let value: Value =
        serde_json::from_str(text).map_err(|e| anyhow!("parsing list response: {e}"))?;
    let cont = value
        .pointer("/metadata/continue")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let objects = match value.get("items").and_then(Value::as_array) {
        Some(items) => items.clone(),
        None => vec![value],
    };
    Ok((TableResult::Objects(objects), cont))
}

// ---- discovery disk cache ----

/// Fresh cached discovery without connecting / exec auth (#75).
pub(crate) fn cached_discovery(cli: &Cli) -> Option<Vec<DiscoveredResource>> {
    if std::env::var("KUBE_OXIDE_DISCOVERY_CACHE")
        .map(|v| matches!(v.as_str(), "off" | "0" | "false" | "no"))
        .unwrap_or(false)
    {
        return None;
    }
    let contexts = list_contexts(cli);
    let ctx_name = cli
        .context
        .clone()
        .or_else(|| contexts.iter().find(|c| c.current).map(|c| c.name.clone()))?;
    let ctx = contexts.iter().find(|c| c.name == ctx_name)?;
    // cluster server from kubeconfig files (no exec)
    // First definition wins, like the merged kubeconfig connect()
    // uses; taking the last file's server would key the cache to a
    // different cluster than the one actually contacted.
    let mut server = None;
    'outer: for path in crate::util::kubeconfig_paths(cli.kubeconfig.as_deref()) {
        if let Ok(kc) = Kubeconfig::read_from(&path) {
            for cl in &kc.clusters {
                if cl.name == ctx.cluster {
                    server = cl.cluster.as_ref().and_then(|c| c.server.clone());
                    break 'outer;
                }
            }
        }
    }
    let server = server?;
    let path = discovery_cache_path(&server, &ctx_name)?;
    let (fetched_at, resources) = read_discovery_cache(&path, &server, &ctx_name)?;
    discovery_cache_fresh(fetched_at, now_unix_secs()).then_some(resources)
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn discovery_cache_fresh(fetched_at: u64, now: u64) -> bool {
    fetched_at <= now && now - fetched_at < DISCOVERY_CACHE_TTL_SECS
}

/// Cache base dir, absolute paths only: a relative HOME or
/// KUBE_OXIDE_CACHE_DIR would resolve inside the cwd, where an
/// untrusted checkout can plant `.kube/cache/discovery/...`
/// entries (the filename/checksum are predictable, so the
/// private-mode read check is the only thing keeping a planted
/// mapping out — do not hand it a plantable location either).
fn discovery_cache_base(
    cache_dir: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    if let Some(dir) = cache_dir.filter(|d| !d.is_empty()) {
        let dir = std::path::PathBuf::from(dir);
        return dir.is_absolute().then_some(dir);
    }
    let home = std::path::PathBuf::from(home?);
    home.is_absolute()
        .then(|| home.join(".kube/cache/discovery"))
}

fn discovery_cache_path(cluster_url: &str, context: &str) -> Option<std::path::PathBuf> {
    let base = discovery_cache_base(
        std::env::var_os("KUBE_OXIDE_CACHE_DIR"),
        std::env::var_os("HOME"),
    )?;
    Some(base.join(discovery_cache_filename(cluster_url, context)))
}

/// `http::Uri` formats cluster URLs with a trailing `/`, raw
/// kubeconfig `server:` usually has none (#81) — normalize so the
/// warm-cache lookup and the writer agree on one identity.
fn normalize_cluster_url(cluster_url: &str) -> String {
    // Also strip userinfo/query/fragment: the cache file must
    // never persist credentials embedded in a kubeconfig
    // server URL (strip_url_userinfo keeps a pathless query).
    let url = cluster_url.split(['?', '#']).next().unwrap_or(cluster_url);
    crate::util::strip_url_userinfo(url.trim_end_matches('/'))
}

fn discovery_cache_filename(cluster_url: &str, context: &str) -> String {
    let cluster_url = normalize_cluster_url(cluster_url);
    let host: String = cluster_url
        .as_str()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    // Hash the full identity: sanitized hosts can collide, and the
    // same server under another context/user may serve different
    // (RBAC-filtered) discovery.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in cluster_url.bytes().chain([0]).chain(context.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{host}-{hash:016x}.json")
}

/// Cache format v3: v1 entries had no integrity check and were
/// read through symlinks without a size cap, so they are not
/// trusted; v2 entries lack categories/singular names. An old
/// file simply misses and is rewritten on fetch.
const DISCOVERY_CACHE_VERSION: u64 = 3;
const DISCOVERY_CACHE_MAX_BYTES: u64 = 16 * 1024 * 1024;
const DISCOVERY_CACHE_MAX_RESOURCES: usize = 20_000;

/// Unkeyed checksum over the bound identity + entries: detects
/// corruption and partial edits. Deliberate tampering is kept
/// out by the private dir/file permissions and no-symlink read
/// below (a key stored beside the cache would add nothing).
/// Fields are charset-validated on read, so the separator bytes
/// cannot appear inside a field and blur boundaries.
fn discovery_cache_checksum(
    cluster_url: &str,
    context: &str,
    fetched_at: u64,
    resources: &[DiscoveredResource],
) -> String {
    let mut material = format!(
        "{}\x1f{context}\x1f{fetched_at}",
        normalize_cluster_url(cluster_url)
    );
    for r in resources {
        material.push_str(&format!(
            "\x1e{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}",
            r.gvr.group,
            r.gvr.version,
            r.gvr.resource,
            r.namespaced,
            r.kind,
            r.shortnames.join("\x1d"),
            r.verbs.join("\x1d"),
            r.categories.join("\x1d"),
            r.singular_name,
        ));
    }
    crate::util::sha256_hex(material.as_bytes())
}

fn write_discovery_cache(
    path: &std::path::Path,
    cluster_url: &str,
    context: &str,
    fetched_at: u64,
    resources: &[DiscoveredResource],
) -> Result<()> {
    let doc = serde_json::json!({
        "version": DISCOVERY_CACHE_VERSION,
        "cluster": normalize_cluster_url(cluster_url),
        "context": context,
        "fetched_at": fetched_at,
        "checksum": discovery_cache_checksum(cluster_url, context, fetched_at, resources),
        "resources": resources.iter().map(|r| serde_json::json!({
            "group": r.gvr.group,
            "version": r.gvr.version,
            "resource": r.gvr.resource,
            "namespaced": r.namespaced,
            "kind": r.kind,
            "shortnames": r.shortnames,
            "verbs": r.verbs,
            "categories": r.categories,
            "singular_name": r.singular_name,
        })).collect::<Vec<_>>(),
    });
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        // Private (0o700, symlink-refusing) cache dir: a
        // pre-planted symlinked or world-writable discovery dir
        // must not let another local user plant entries that map
        // resource names to attacker-chosen GVRs.
        crate::fsutil::ensure_private_dir(parent)?;
    }
    // Atomic private write: predictable tmp names + fs::write
    // would follow a pre-planted symlink in the cache dir.
    crate::fsutil::atomic_write_private(path, &serde_json::to_vec(&doc)?)
}

/// Read the cache file without following a symlink at the final
/// component, with a size cap, and only if neither the file nor
/// its directory grants group/other any access. Our writer only
/// leaves 0o700/0o600, so a looser mode (e.g. a planted 0o644
/// file in a 0o755 dir, checksum recomputed — it is unkeyed)
/// was not written by us for this user. Any doubt is a miss.
fn read_discovery_cache_bytes(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::Read;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let meta = std::fs::symlink_metadata(parent).ok()?;
        if meta.file_type().is_symlink() || !meta.is_dir() || !is_private_mode(&meta) {
            return None;
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "macos"))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(target_os = "macos")]
        const O_NOFOLLOW: i32 = 0x0100;
        #[cfg(not(target_os = "macos"))]
        const O_NOFOLLOW: i32 = 0o400000;
        options.custom_flags(O_NOFOLLOW);
    }
    #[cfg(all(
        unix,
        not(any(target_os = "linux", target_os = "android", target_os = "macos"))
    ))]
    if std::fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true)
    {
        return None;
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > DISCOVERY_CACHE_MAX_BYTES || !is_private_mode(&meta) {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(DISCOVERY_CACHE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= DISCOVERY_CACHE_MAX_BYTES).then_some(bytes)
}

#[cfg(unix)]
fn is_private_mode(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o077 == 0
}

#[cfg(not(unix))]
fn is_private_mode(_meta: &std::fs::Metadata) -> bool {
    true
}

/// Strict field shapes for a cached entry. Anything outside the
/// shapes real discovery produces (path separators, control
/// characters, oversized strings) rejects the whole document:
/// silently dropping malformed entries would let a tampered
/// file keep the entries the tamperer wants trusted.
fn valid_cached_group(group: &str) -> bool {
    group.is_empty()
        || (group.len() <= 253
            && group.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && label
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                    && label
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphanumeric())
                    && label
                        .chars()
                        .last()
                        .is_some_and(|c| c.is_ascii_alphanumeric())
            }))
}

fn valid_cached_name(value: &str, max_len: usize, extra: &str) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || extra.contains(c))
        && value
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
}

fn valid_cached_kind(kind: &str) -> bool {
    kind.is_empty()
        || (kind.len() <= 128
            && kind.chars().all(|c| c.is_ascii_alphanumeric())
            && kind.chars().next().is_some_and(|c| c.is_ascii_alphabetic()))
}

fn cached_str_list(value: Option<&Value>, max_items: usize) -> Option<Vec<String>> {
    let items = value?.as_array()?;
    if items.len() > max_items {
        return None;
    }
    items
        .iter()
        .map(|item| item.as_str().map(str::to_string))
        .collect()
}

fn parse_cached_resource(entry: &Value) -> Option<DiscoveredResource> {
    let group = entry.get("group")?.as_str()?;
    let version = entry.get("version")?.as_str()?;
    let resource = entry.get("resource")?.as_str()?;
    let kind = entry.get("kind")?.as_str()?;
    let shortnames = cached_str_list(entry.get("shortnames"), 32)?;
    let verbs = cached_str_list(entry.get("verbs"), 32)?;
    let categories = cached_str_list(entry.get("categories"), 32)?;
    let singular_name = entry.get("singular_name")?.as_str()?;
    if !valid_cached_group(group)
        || !valid_cached_name(version, 63, "")
        || !valid_cached_name(resource, 128, "-")
        || !valid_cached_kind(kind)
        || verbs.is_empty()
        || !shortnames.iter().all(|s| valid_cached_name(s, 63, "-"))
        || !categories.iter().all(|s| valid_cached_name(s, 63, "-"))
        || !(singular_name.is_empty() || valid_cached_name(singular_name, 128, "-"))
        || !verbs
            .iter()
            .all(|v| !v.is_empty() && v.len() <= 32 && v.chars().all(|c| c.is_ascii_lowercase()))
    {
        return None;
    }
    Some(DiscoveredResource {
        gvr: Gvr::new(group, version, resource),
        namespaced: entry.get("namespaced")?.as_bool()?,
        kind: kind.to_string(),
        shortnames,
        verbs,
        categories,
        singular_name: singular_name.to_string(),
    })
}

fn read_discovery_cache(
    path: &std::path::Path,
    cluster_url: &str,
    context: &str,
) -> Option<(u64, Vec<DiscoveredResource>)> {
    let bytes = read_discovery_cache_bytes(path)?;
    let doc: Value = serde_json::from_slice(&bytes).ok()?;
    if doc.get("version").and_then(Value::as_u64) != Some(DISCOVERY_CACHE_VERSION)
        || doc
            .get("cluster")
            .and_then(Value::as_str)
            .map(normalize_cluster_url)
            .as_deref()
            != Some(normalize_cluster_url(cluster_url).as_str())
        || doc.get("context").and_then(Value::as_str) != Some(context)
    {
        return None;
    }
    let fetched_at = doc.get("fetched_at").and_then(Value::as_u64)?;
    // A future-dated entry would become "fresh" later and pin
    // its mapping; allow only small clock skew.
    if fetched_at == 0 || fetched_at > now_unix_secs().saturating_add(300) {
        return None;
    }
    let entries = doc.get("resources").and_then(Value::as_array)?;
    if entries.is_empty() || entries.len() > DISCOVERY_CACHE_MAX_RESOURCES {
        return None;
    }
    let resources = entries
        .iter()
        .map(parse_cached_resource)
        .collect::<Option<Vec<_>>>()?;
    let mut seen = std::collections::HashSet::new();
    if !resources
        .iter()
        .all(|r| seen.insert((&r.gvr.group, &r.gvr.version, &r.gvr.resource)))
    {
        return None;
    }
    if doc.get("checksum").and_then(Value::as_str)
        != Some(discovery_cache_checksum(cluster_url, context, fetched_at, &resources).as_str())
    {
        return None;
    }
    Some((fetched_at, resources))
}

#[cfg(test)]
mod table_discovery_tests {
    use super::*;

    #[test]
    fn aggregated_discovery_all_versions_preferred_wins_and_non_listable() {
        let doc = serde_json::json!({
            "kind": "APIGroupDiscoveryList",
            "items": [
                {"metadata": {"name": ""}, "versions": [
                    {"version": "v1", "resources": [
                        {"resource": "events", "scope": "Namespaced",
                         "responseKind": {"kind": "Event"},
                         "singularResource": "event", "categories": ["all"],
                         "verbs": ["get", "list"], "shortNames": ["ev"]},
                        {"resource": "bindings", "scope": "Namespaced",
                         "responseKind": {"kind": "Binding"},
                         "verbs": ["create"]}
                    ]}
                ]},
                {"metadata": {"name": "example.com"}, "versions": [
                    {"version": "v2", "resources": [
                        {"resource": "widgets", "scope": "Namespaced",
                         "responseKind": {"kind": "Widget"},
                         "verbs": ["get", "list"]}
                    ]},
                    {"version": "v1", "resources": [
                        {"resource": "gadgets", "scope": "Cluster",
                         "responseKind": {"kind": "Gadget"},
                         "verbs": ["get", "list"]},
                        {"resource": "widgets", "scope": "Namespaced",
                         "responseKind": {"kind": "Widget"},
                         "verbs": ["get", "list"]}
                    ]}
                ]}
            ]
        });
        let out = parse_aggregated_discovery(&doc);
        // #67: gadgets exists only in the non-preferred v1 and must
        // be kept; widgets is in both versions and stays at the
        // preferred v2 (no duplicate).
        assert_eq!(out.len(), 4, "all versions, deduped: {out:?}");
        let events = out.iter().find(|r| r.gvr.resource == "events").unwrap();
        assert_eq!(events.gvr.group, "");
        assert_eq!(events.shortnames, vec!["ev".to_string()]);
        assert_eq!(events.categories, vec!["all".to_string()]);
        assert_eq!(events.singular_name, "event");
        assert!(
            out.iter()
                .any(|r| r.gvr.resource == "bindings" && r.verbs == vec!["create".to_string()])
        );
        assert!(
            out.iter()
                .any(|r| r.gvr.resource == "widgets" && r.gvr.version == "v2")
        );
        assert_eq!(
            out.iter().filter(|r| r.gvr.resource == "widgets").count(),
            1
        );
        let gadgets = out.iter().find(|r| r.gvr.resource == "gadgets").unwrap();
        assert_eq!(gadgets.gvr.version, "v1");
        assert!(!gadgets.namespaced);
        // Legacy documents parse as empty -> caller falls back.
        assert!(
            parse_aggregated_discovery(&serde_json::json!({"kind": "APIGroupList", "groups": []}))
                .is_empty()
        );
    }

    #[test]
    fn table_page_cells_and_fallback() {
        let (result, cont) = parse_table_page(
            r#"{"kind":"Table","apiVersion":"meta.k8s.io/v1",
                "metadata":{"continue":"next"},
                "columnDefinitions":[
                    {"name":"Name","priority":0},
                    {"name":"IP","priority":1}],
                "rows":[{"cells":["web",null],
                         "object":{"metadata":{"name":"web","namespace":"default",
                                               "labels":{"app":"web"}}}},
                        {"cells":[3,true]}]}"#,
        )
        .unwrap();
        assert_eq!(cont.as_deref(), Some("next"));
        let TableResult::Table(table) = result else {
            panic!("expected Table");
        };
        assert_eq!(table.columns[1].priority, 1);
        assert_eq!(table.rows[0].cells, vec!["web", "<none>"]);
        assert_eq!(table.rows[0].labels, vec![("app".into(), "web".into())]);
        assert_eq!(table.rows[1].cells, vec!["3", "true"]);
        assert_eq!(table.rows[1].name, "");

        let (result, _) =
            parse_table_page(r#"{"kind":"PodList","items":[{"metadata":{"name":"web"}}]}"#)
                .unwrap();
        let TableResult::Objects(objects) = result else {
            panic!("expected JSON fallback");
        };
        assert_eq!(objects[0]["metadata"]["name"], "web");
    }

    #[test]
    fn discovery_cache_roundtrip_and_freshness() {
        let dir =
            std::env::temp_dir().join(format!("kube-oxide-cache-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(discovery_cache_filename("https://example.com:6443", "ctx"));
        let resources = vec![DiscoveredResource {
            gvr: Gvr::new("", "v1", "events"),
            namespaced: true,
            kind: "Event".into(),
            shortnames: vec!["ev".into()],
            verbs: vec!["get".into(), "list".into()],
            categories: vec!["all".into()],
            singular_name: "event".into(),
        }];
        write_discovery_cache(&path, "https://example.com:6443", "ctx", 1000, &resources).unwrap();
        let (fetched_at, back) =
            read_discovery_cache(&path, "https://example.com:6443", "ctx").unwrap();
        assert_eq!(fetched_at, 1000);
        assert_eq!(back, resources);
        // Trailing-slash mismatch (#81): writer stores the Uri form
        // with `/`, warm lookup hashes raw kubeconfig without it.
        assert_eq!(
            discovery_cache_filename("https://example.com:6443/", "ctx"),
            discovery_cache_filename("https://example.com:6443", "ctx")
        );
        assert!(read_discovery_cache(&path, "https://example.com:6443/", "ctx").is_some());
        // Another context/cluster must not read this entry.
        assert!(read_discovery_cache(&path, "https://example.com:6443", "other").is_none());
        assert!(read_discovery_cache(&path, "https://other.example.com", "ctx").is_none());
        assert!(discovery_cache_fresh(
            1000,
            1000 + DISCOVERY_CACHE_TTL_SECS - 1
        ));
        assert!(!discovery_cache_fresh(
            1000,
            1000 + DISCOVERY_CACHE_TTL_SECS
        ));
        assert!(!discovery_cache_fresh(2000, 1000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovery_cache_rejects_tampered_and_malformed() {
        let dir = crate::fsutil::private_temp_dir("kube-oxide-cache-test").unwrap();
        let path = dir.path().join("cache.json");
        let resources = vec![DiscoveredResource {
            gvr: Gvr::new("", "v1", "pods"),
            namespaced: true,
            kind: "Pod".into(),
            shortnames: vec!["po".into()],
            verbs: vec!["get".into(), "list".into()],
            categories: vec!["all".into()],
            singular_name: "pod".into(),
        }];
        let now = now_unix_secs();
        write_discovery_cache(&path, "https://example.com:6443", "ctx", now, &resources).unwrap();
        assert!(read_discovery_cache(&path, "https://example.com:6443", "ctx").is_some());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Writer leaves a 0o600 file in a 0o700 dir.
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        let original = std::fs::read_to_string(&path).unwrap();
        // Tamper: remap pods -> secrets without fixing checksum.
        std::fs::write(&path, original.replace("\"pods\"", "\"secrets\"")).unwrap();
        assert!(read_discovery_cache(&path, "https://example.com:6443", "ctx").is_none());
        // Malformed entry (path traversal in resource) rejects the
        // whole document even with a recomputed checksum.
        let mut evil = resources.clone();
        evil[0].gvr.resource = "../secrets".into();
        write_discovery_cache(&path, "https://example.com:6443", "ctx", now, &evil).unwrap();
        assert!(read_discovery_cache(&path, "https://example.com:6443", "ctx").is_none());
        // Duplicate GVR and future-dated entries are rejected.
        let dup = vec![resources[0].clone(), resources[0].clone()];
        write_discovery_cache(&path, "https://example.com:6443", "ctx", now, &dup).unwrap();
        assert!(read_discovery_cache(&path, "https://example.com:6443", "ctx").is_none());
        write_discovery_cache(
            &path,
            "https://example.com:6443",
            "ctx",
            now + 86_400,
            &resources,
        )
        .unwrap();
        assert!(read_discovery_cache(&path, "https://example.com:6443", "ctx").is_none());
        // Oversized file is a miss, not an unbounded read.
        std::fs::write(&path, vec![b' '; (DISCOVERY_CACHE_MAX_BYTES + 1) as usize]).unwrap();
        assert!(read_discovery_cache(&path, "https://example.com:6443", "ctx").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn discovery_cache_rejects_symlink_and_writable_paths() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::fsutil::private_temp_dir("kube-oxide-cache-test").unwrap();
        let resources = vec![DiscoveredResource {
            gvr: Gvr::new("", "v1", "pods"),
            namespaced: true,
            kind: "Pod".into(),
            shortnames: vec![],
            verbs: vec!["list".into()],
            categories: vec![],
            singular_name: "pod".into(),
        }];
        let now = now_unix_secs();
        let real = dir.path().join("real.json");
        write_discovery_cache(&real, "https://example.com:6443", "ctx", now, &resources).unwrap();
        // Symlinked cache file: never followed on read, and the
        // writer replaces the link instead of its target.
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(read_discovery_cache(&link, "https://example.com:6443", "ctx").is_none());
        // Group/other-writable file or directory: another local
        // user could have planted the entry.
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o666)).unwrap();
        assert!(read_discovery_cache(&real, "https://example.com:6443", "ctx").is_none());
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(read_discovery_cache(&real, "https://example.com:6443", "ctx").is_none());
        // Group/other-readable (the shape a planted file in a
        // shared/world-readable dir has, checksum recomputed):
        // our writer only ever leaves 0o700/0o600, so anything
        // looser was not written by us for this user.
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_discovery_cache(&real, "https://example.com:6443", "ctx").is_none());
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(read_discovery_cache(&real, "https://example.com:6443", "ctx").is_none());
        // A relative HOME/cache dir would resolve inside the cwd
        // (an untrusted checkout can plant .kube/cache there).
        assert!(discovery_cache_base(None, Some("relative/home".into())).is_none());
        assert!(discovery_cache_base(None, Some("".into())).is_none());
        assert!(discovery_cache_base(Some("relative/cache".into()), None).is_none());
        assert_eq!(
            discovery_cache_base(None, Some("/home/u".into())),
            Some(std::path::PathBuf::from("/home/u/.kube/cache/discovery"))
        );
        // Writer refuses a symlinked cache directory outright.
        let target_dir = dir.path().join("target");
        std::fs::create_dir(&target_dir).unwrap();
        let link_dir = dir.path().join("linkdir");
        std::os::unix::fs::symlink(&target_dir, &link_dir).unwrap();
        assert!(
            write_discovery_cache(
                &link_dir.join("cache.json"),
                "https://example.com:6443",
                "ctx",
                now,
                &resources,
            )
            .is_err()
        );
        assert!(!target_dir.join("cache.json").exists());
    }
}

/// CPU quantity as kubectl prints it in describe/allocated
/// resources: whole cores bare, anything else millicores
/// (1001m, never the lossy unitless 1.0).
pub(crate) fn format_cpu(millis: f64) -> String {
    let rounded = millis.round() as i64;
    if rounded >= 1000 && rounded % 1000 == 0 {
        format!("{}", rounded / 1000)
    } else {
        format!("{rounded}m")
    }
}

/// CPU as `kubectl top` prints it: always millicores, so
/// aggregation keeps full precision (1001m, not 1000m/1.0).
pub(crate) fn format_cpu_millis(millis: f64) -> String {
    format!("{}m", millis.round() as i64)
}

pub(crate) fn format_memory(bytes: f64) -> String {
    const MI: f64 = 1024.0 * 1024.0;
    const GI: f64 = MI * 1024.0;
    if bytes >= GI {
        format!("{:.1}Gi", bytes / GI)
    } else if bytes >= MI {
        format!("{}Mi", (bytes / MI).round() as i64)
    } else if bytes >= 1024.0 {
        format!("{}Ki", (bytes / 1024.0).round() as i64)
    } else {
        format!("{}B", bytes as i64)
    }
}

#[cfg(test)]
mod quantity_tests {
    use super::*;

    #[test]
    fn user_agent_header_set_once() {
        let mut config = Config::new("http://127.0.0.1:6443".parse().unwrap());
        config.headers.push((
            http::header::USER_AGENT,
            http::HeaderValue::from_static("old-agent"),
        ));
        set_user_agent_header(&mut config);
        let agents: Vec<&str> = config
            .headers
            .iter()
            .filter(|(name, _)| *name == http::header::USER_AGENT)
            .filter_map(|(_, value)| value.to_str().ok())
            .collect();
        assert_eq!(agents, [user_agent().as_str()]);
        assert!(agents[0].starts_with("kube-oxide/"));
    }

    #[test]
    fn cpu_and_memory_quantities() {
        assert_eq!(crate::util::parse_cpu_millis("250m"), 250.0);
        assert_eq!(crate::util::parse_cpu_millis("2"), 2000.0);
        assert_eq!(crate::util::parse_cpu_millis("1500000n"), 1.5);
        assert_eq!(format_cpu(250.0), "250m");
        assert_eq!(format_cpu(1500.0), "1500m");
        assert_eq!(format_cpu(1001.0), "1001m");
        assert_eq!(format_cpu(2000.0), "2");
        // top aggregation: 1001m stays 1001m end to end.
        assert_eq!(format_cpu_millis(1001.0), "1001m");
        assert_eq!(format_cpu_millis(1000.0), "1000m");
        assert_eq!(
            format_cpu_millis(
                crate::util::parse_cpu_millis("600m") + crate::util::parse_cpu_millis("401m")
            ),
            "1001m"
        );
        assert_eq!(
            crate::util::parse_memory_bytes("128Mi"),
            128.0 * 1024.0 * 1024.0
        );
        assert_eq!(format_memory(128.0 * 1024.0 * 1024.0), "128Mi");
        assert_eq!(format_memory(2.0 * 1024.0_f64.powi(3)), "2.0Gi");
    }
}

pub(crate) fn url_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Go-style duration ("30s", "2m", "1m30s", "1h", "500ms") or bare
/// seconds. Negative and malformed values are rejected.
pub(crate) fn parse_duration_secs(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(secs) = text.parse::<f64>() {
        return valid_duration_secs(secs).then_some(secs);
    }
    let mut rest = text;
    let mut total = 0.0;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let value: f64 = rest[..digits].parse().ok()?;
        rest = &rest[digits..];
        let unit_secs = if let Some(r) = rest.strip_prefix("ms") {
            rest = r;
            0.001
        } else if let Some(r) = rest.strip_prefix("us").or_else(|| rest.strip_prefix("µs")) {
            rest = r;
            0.000_001
        } else if let Some(r) = rest.strip_prefix("ns") {
            rest = r;
            0.000_000_001
        } else {
            let (secs, r) = match rest.chars().next()? {
                's' => (1.0, &rest[1..]),
                'm' => (60.0, &rest[1..]),
                'h' => (3600.0, &rest[1..]),
                _ => return None,
            };
            rest = r;
            secs
        };
        total += value * unit_secs;
        if !valid_duration_secs(total) {
            return None;
        }
    }
    valid_duration_secs(total).then_some(total)
}

/// A duration must be finite, non-negative, and representable as a
/// `std::time::Duration` (#71: `inf`/`1e20` used to panic in
/// `Duration::from_secs_f64`).
/// Upper bound for any user-supplied duration (#79): finite values
/// like 1e19 fit in a `Duration` but overflow `Instant::now() + d`.
pub(crate) const MAX_DURATION_SECS: f64 = 1_000_000_000.0; // ~31 years

fn valid_duration_secs(secs: f64) -> bool {
    secs.is_finite()
        && (0.0..=MAX_DURATION_SECS).contains(&secs)
        && std::time::Duration::try_from_secs_f64(secs).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_encoding() {
        assert_eq!(parse_duration_secs("30s"), Some(30.0));
        assert_eq!(parse_duration_secs("2m"), Some(120.0));
        assert_eq!(parse_duration_secs("500ms"), Some(0.5));
        assert_eq!(parse_duration_secs("5m"), Some(300.0));
        assert_eq!(parse_duration_secs("1m30s"), Some(90.0));
        assert_eq!(parse_duration_secs("1h"), Some(3600.0));
        assert_eq!(parse_duration_secs("0"), Some(0.0));
        assert_eq!(parse_duration_secs("banana"), None);
        assert_eq!(parse_duration_secs("-5s"), None);
        assert_eq!(parse_duration_secs(""), None);
        // #71: non-finite / unrepresentable durations must not parse.
        for bad in [
            "inf",
            "infinity",
            "-inf",
            "NaN",
            "1e20",
            "1e308s",
            "999999999999999999h",
            "1e19",
            "1000000001",
            "277778h",
        ] {
            assert_eq!(parse_duration_secs(bad), None, "{bad}");
        }
        assert_eq!(url_encode("a/b+c="), "a%2Fb%2Bc%3D");
    }

    #[tokio::test]
    async fn capped_lines_watch_error_and_log_truncate() {
        use futures::StreamExt;
        let collect = |data: Vec<u8>, max: usize, cap: LineCap| async move {
            capped_lines(futures::io::Cursor::new(data), max, cap)
                .collect::<Vec<_>>()
                .await
        };
        // Normal lines, CRLF, blank line, no trailing newline.
        let lines = collect(b"one\r\n\nthree".to_vec(), 16, LineCap::Error).await;
        let lines: Vec<String> = lines.into_iter().map(|l| l.unwrap()).collect();
        assert_eq!(lines, ["one", "", "three"]);
        // Watch mode: oversized event (with or without a
        // terminating newline) errors instead of buffering on.
        for data in [vec![b'x'; 100], {
            let mut d = vec![b'x'; 100];
            d.push(b'\n');
            d.extend_from_slice(b"{\"type\":\"ADDED\"}\n");
            d
        }] {
            let lines = collect(data, 16, LineCap::Error).await;
            assert_eq!(lines.len(), 1);
            let err = lines.into_iter().next().unwrap().unwrap_err();
            assert!(err.to_string().contains("exceeds 16 byte cap"), "{err}");
        }
        // Log mode: oversized line truncated within the cap
        // (marker included), following lines intact — including
        // when the long line spans many read chunks.
        let mut data = vec![b'x'; 20_000];
        data.extend_from_slice(b"\nnext\n");
        let lines = collect(data, 100, LineCap::Truncate).await;
        let lines: Vec<String> = lines.into_iter().map(|l| l.unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].len() <= 100, "{}", lines[0].len());
        assert!(lines[0].ends_with("…[truncated]"), "{}", lines[0]);
        assert_eq!(lines[1], "next");
        // Truncated final line with no newline at EOF.
        let lines = collect(vec![b'x'; 500], 100, LineCap::Truncate).await;
        assert_eq!(lines.len(), 1);
        assert!(lines[0].as_ref().unwrap().ends_with("…[truncated]"));
    }
}

#[cfg(test)]
mod auth_tests {
    use super::*;

    fn config_with_exec(script: &str) -> Config {
        let mut config = Config::new("https://127.0.0.1:6443".parse().unwrap());
        config.auth_info = serde_json::from_value(serde_json::json!({
            "exec": {
                "apiVersion": "client.authentication.k8s.io/v1",
                "command": "sh",
                "args": ["-c", script],
                "interactiveMode": "Never",
                "provideClusterInfo": true
            }
        }))
        .unwrap();
        config
    }

    #[test]
    fn exec_plugin_token_oidc_style() {
        // OIDC/GKE/AKS plugins all return ExecCredential status.token.
        let mut config = config_with_exec("printf '{\"status\":{\"token\":\"oidc-token-123\"}}'");
        resolve_exec_auth_once(&mut config).unwrap();
        assert!(
            config.auth_info.exec.is_none(),
            "exec cleared after one run"
        );
        // SecretString Debug is redacted; presence is the assertion.
        assert!(config.auth_info.token.is_some());
    }

    #[test]
    fn exec_plugin_client_certificate_is_base64_encoded() {
        let mut config = config_with_exec(
            "printf '{\"status\":{\"clientCertificateData\":\"CERTPEM\",\"clientKeyData\":\"KEYPEM\"}}'",
        );
        resolve_exec_auth_once(&mut config).unwrap();
        assert_eq!(
            config.auth_info.client_certificate_data.as_deref(),
            Some(crate::util::base64_encode(b"CERTPEM").as_str())
        );
        assert!(config.auth_info.client_key_data.is_some());
    }

    #[test]
    fn exec_plugin_provide_cluster_info_env() {
        let mut config = config_with_exec(
            "case \"$KUBERNETES_EXEC_INFO\" in *127.0.0.1:6443*) printf '{\"status\":{\"token\":\"t\"}}';; *) exit 3;; esac",
        );
        resolve_exec_auth_once(&mut config).unwrap();
    }

    #[test]
    fn exec_plugin_env_name_value_pairs() {
        // #44: exec.env [{name: TEST_PROFILE, value: expected-val}]
        // must reach the plugin as TEST_PROFILE=expected-val, not as
        // literal `name`/`value` variables.
        let mut config = Config::new("https://127.0.0.1:6443".parse().unwrap());
        config.auth_info = serde_json::from_value(serde_json::json!({
            "exec": {
                "apiVersion": "client.authentication.k8s.io/v1beta1",
                "command": "sh",
                "args": ["-c", "test \"$TEST_PROFILE\" = expected-val && test -z \"$name\" && printf '{\"status\":{\"token\":\"t\"}}'"],
                "env": [{"name": "TEST_PROFILE", "value": "expected-val"}],
                "interactiveMode": "Never"
            }
        }))
        .unwrap();
        resolve_exec_auth_once(&mut config).unwrap();
        assert!(config.auth_info.token.is_some());
    }

    #[test]
    fn exec_plugin_failure_and_garbage_are_errors() {
        let mut config = config_with_exec("exit 1");
        assert!(resolve_exec_auth_once(&mut config).is_err());
        let mut config = config_with_exec("echo not-json");
        assert!(resolve_exec_auth_once(&mut config).is_err());
        let mut config = config_with_exec("printf '{\"status\":{}}'");
        assert!(resolve_exec_auth_once(&mut config).is_err());
    }

    #[test]
    fn explicit_token_skips_exec_plugin() {
        // Plugin would fail; explicit token must win without running it.
        let mut config = config_with_exec("exit 1");
        config.auth_info.token = Some("explicit".into());
        resolve_exec_auth_once(&mut config).unwrap();
    }

    #[tokio::test]
    async fn ipv6_cluster_url_constructs() {
        let client = KubeClient::from_url("https://[::1]:6443", "default").unwrap();
        assert_eq!(client.cluster_url, "https://[::1]:6443");
        assert!(KubeClient::from_url("https://[::1", "default").is_err());
        // Schemeless / hostless URLs and empty namespaces error
        // instead of building a client that fails obscurely later.
        assert!(KubeClient::from_url("example.com:6443", "default").is_err());
        assert!(KubeClient::from_url("https://", "default").is_err());
        assert!(KubeClient::from_url("", "default").is_err());
        assert!(KubeClient::from_url("https://example.com", "").is_err());
    }

    #[test]
    fn raw_method_and_continue_token_guards() {
        assert_eq!(parse_raw_method("DELETE").unwrap(), Method::DELETE);
        assert!(parse_raw_method("DELET").is_err());
        assert!(parse_raw_method("").is_err());
        let mut seen = std::collections::HashSet::new();
        assert_eq!(
            advance_continue(&mut seen, Some("a".into())).unwrap(),
            Some("a".into())
        );
        assert!(advance_continue(&mut seen, Some("a".into())).is_err());
        assert_eq!(advance_continue(&mut seen, None).unwrap(), None);
    }

    #[test]
    fn exec_plugin_timeout_kills_sleeping_plugin() {
        // A non-interactive plugin that never exits / never
        // closes stdout is killed at the deadline, not waited on.
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "exec sleep 30"]);
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::piped());
        let started = std::time::Instant::now();
        let err = run_exec_plugin(
            &mut cmd,
            "sleeping-plugin",
            Some(std::time::Duration::from_millis(200)),
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "took {:?}",
            started.elapsed()
        );
        // A plugin that prints a credential then hangs (stdout
        // open, no exit) is also bounded by the deadline.
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "printf '{}'; exec sleep 30"]);
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::piped());
        let err = run_exec_plugin(
            &mut cmd,
            "hanging-plugin",
            Some(std::time::Duration::from_millis(200)),
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err}");
    }

    #[test]
    fn exec_plugin_oversized_wrong_kind_and_empty_token_rejected() {
        // Runaway plugin output is capped, not buffered unbounded.
        let mut config = config_with_exec("head -c 2097152 /dev/zero | tr '\\0' x");
        assert!(resolve_exec_auth_once(&mut config).is_err());
        let mut config = config_with_exec(
            "printf '{\"kind\":\"NotExecCredential\",\"status\":{\"token\":\"t\"}}'",
        );
        assert!(resolve_exec_auth_once(&mut config).is_err());
        let mut config = config_with_exec(
            "printf '{\"apiVersion\":\"client.authentication.k8s.io/v1beta1\",\"status\":{\"token\":\"t\"}}'",
        );
        assert!(resolve_exec_auth_once(&mut config).is_err());
        let mut config = config_with_exec("printf '{\"status\":{\"token\":\"\"}}'");
        assert!(resolve_exec_auth_once(&mut config).is_err());
    }

    #[test]
    fn cluster_url_credentials_and_api_path_guards() {
        // Userinfo/query in --server: rejected, and the error must
        // not echo the credential back.
        for url in [
            "https://user:pass@example.com:6443",
            "https://example.com:6443?token=secret",
            "https://example.com:6443#secret",
        ] {
            let err = match KubeClient::from_url(url, "default") {
                Ok(_) => panic!("{url} must be rejected"),
                Err(e) => e,
            };
            assert!(!err.to_string().contains("pass"), "{err}");
            assert!(!err.to_string().contains("secret"), "{err}");
        }
        assert!(validate_api_path("/api/v1/pods?limit=1").is_ok());
        for bad in [
            "https://evil.example/api",
            "//evil.example/api",
            "/api\\v1",
            "api/v1",
            "/api/v1 pods",
        ] {
            assert!(validate_api_path(bad).is_err(), "{bad}");
        }
        assert_eq!(
            path_for_error("/api/v1/pods?continue=secret-token"),
            "/api/v1/pods"
        );
    }

    #[test]
    fn proxy_url_config_is_preserved() {
        // kube-rs loader fills proxy_url from kubeconfig proxy-url /
        // HTTPS_PROXY with NO_PROXY matching (http-proxy feature);
        // guard that the field exists and round-trips a proxy URI.
        let mut config = Config::new("https://example.com:6443".parse().unwrap());
        config.proxy_url = Some("http://proxy.corp:3128".parse().unwrap());
        assert_eq!(config.proxy_url.unwrap().host(), Some("proxy.corp"));
    }
}

/// Dedupe terminal resize events for exec/attach TTY sessions:
/// forwards the initial size and each actual change, ignores
/// zero-sized reports (some terminals report 0x0 on startup).
#[derive(Default)]
pub(crate) struct ResizeTracker {
    last: (u16, u16),
}

impl ResizeTracker {
    pub fn next(&mut self, width: u16, height: u16) -> Option<(u16, u16)> {
        if width == 0 || height == 0 || (width, height) == self.last {
            return None;
        }
        self.last = (width, height);
        Some((width, height))
    }
}

#[cfg(test)]
mod resize_tests {
    use super::ResizeTracker;

    #[test]
    fn resize_dedupes_and_ignores_zero() {
        let mut tracker = ResizeTracker::default();
        assert_eq!(tracker.next(0, 0), None);
        assert_eq!(tracker.next(80, 24), Some((80, 24)));
        assert_eq!(tracker.next(80, 24), None);
        assert_eq!(tracker.next(120, 40), Some((120, 40)));
        assert_eq!(tracker.next(0, 40), None);
        assert_eq!(tracker.next(120, 40), None);
        assert_eq!(tracker.next(80, 24), Some((80, 24)));
    }
}
