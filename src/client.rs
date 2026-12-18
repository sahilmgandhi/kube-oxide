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
use serde_json::Value;

use crate::cli::Cli;
use crate::resource::Gvr;

/// Consistent User-Agent for audit-log attribution across all binaries.
pub fn user_agent() -> String {
    format!(
        "kube-oxide/{} ({}/{})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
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

fn kubeconfig_paths(cli: &Cli) -> Vec<String> {
    if let Some(path) = &cli.kubeconfig {
        return vec![path.clone()];
    }
    if let Ok(env) = std::env::var("KUBECONFIG")
        && !env.is_empty()
    {
        return env.split(':').map(|s| s.to_string()).collect();
    }
    let home = std::env::var("HOME").unwrap_or_default();
    vec![format!("{home}/.kube/config")]
}

/// List contexts from the kubeconfig file(s), for the contexts view.
pub fn list_contexts(cli: &Cli) -> Vec<ContextInfo> {
    let mut out = Vec::new();
    for path in kubeconfig_paths(cli) {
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
    cmd.args(exec.args.clone().unwrap_or_default());
    if let Some(env) = &exec.env {
        for pair in env {
            for (k, v) in pair {
                cmd.env(k, v);
            }
        }
    }
    if exec.provide_cluster_info {
        let info = serde_json::json!({
            "kind": "ExecCredential",
            "apiVersion": exec.api_version.clone().unwrap_or_else(|| "client.authentication.k8s.io/v1".into()),
            "spec": {"cluster": {"server": config.cluster_url.to_string()}}
        });
        cmd.env("KUBERNETES_EXEC_INFO", info.to_string());
    }
    let out = cmd
        .output()
        .map_err(|e| anyhow!("unable to run auth exec {command}: {e}"))?;
    if !out.status.success() {
        return Err(anyhow!(
            "auth exec command '{command}' failed with status {}",
            out.status
        ));
    }
    let cred: Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| anyhow!("failed to parse exec credential output: {e}"))?;
    let status = cred
        .get("status")
        .ok_or_else(|| anyhow!("exec-plugin response did not contain a status"))?;
    if let (Some(cert), Some(key)) = (
        status.get("clientCertificateData").and_then(Value::as_str),
        status.get("clientKeyData").and_then(Value::as_str),
    ) {
        // kubeconfig *-data fields are base64 PEM; ExecCredential
        // returns raw PEM, so encode to match.
        config.auth_info.client_certificate_data = Some(base64_encode(cert.as_bytes()));
        config.auth_info.client_key_data = Some(base64_encode(key.as_bytes()).into());
    } else if let Some(token) = status.get("token").and_then(Value::as_str) {
        config.auth_info.token = Some(token.to_string().into());
    } else {
        return Err(anyhow!(
            "exec-plugin response contained neither token nor client certificate"
        ));
    }
    Ok(())
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b[2] & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

impl KubeClient {
    pub async fn connect(cli: &Cli) -> Result<Self> {
        // kube-rs reads KUBECONFIG itself; honor --kubeconfig by pointing it
        // there for this process.
        if let Some(path) = &cli.kubeconfig {
            // SAFETY: set before any threads read the environment in anger;
            // this is a single-purpose CLI process.
            unsafe { std::env::set_var("KUBECONFIG", path) };
        }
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
        let mut config = match Config::from_kubeconfig(&options).await {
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
            (None, Some(path)) => Some(
                std::fs::read_to_string(path)
                    .map_err(|e| anyhow!("reading --token-file {path}: {e}"))?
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
        if let Some(timeout) = &cli.request_timeout
            && let Some(secs) = parse_duration_secs(timeout)
        {
            config.read_timeout = Some(std::time::Duration::from_secs_f64(secs));
            config.connect_timeout = Some(std::time::Duration::from_secs_f64(secs));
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
        let cluster_url = config.cluster_url.to_string();
        let default_namespace = config.default_namespace.clone();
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
        let uri: http::Uri = url.parse().context("parsing cluster url")?;
        let mut config = Config::new(uri);
        config.default_namespace = namespace.to_string();
        let client = Client::try_from(config)?;
        Ok(Self {
            client,
            context_name: "test".into(),
            cluster_url: url.to_string(),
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
        let method = match method {
            "GET" => Method::GET,
            "POST" => Method::POST,
            "PUT" => Method::PUT,
            "PATCH" => Method::PATCH,
            "DELETE" => Method::DELETE,
            _ => Method::GET,
        };
        self.request_json(method, path, body).await
    }

    /// PATCH with an explicit content type (merge/strategic/json/SSA).
    pub async fn patch_typed(
        &self,
        path: &str,
        content_type: &str,
        body: Vec<u8>,
    ) -> Result<Value> {
        let req = Request::builder()
            .method(Method::PATCH)
            .uri(path)
            .header("accept", "application/json")
            .header("user-agent", user_agent())
            .header("content-type", content_type)
            .body(body)?;
        let value: Value = self.client.request(req).await?;
        Ok(value)
    }

    async fn request_json(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("accept", "application/json")
            .header("user-agent", user_agent());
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
            .map_err(|e| anyhow!("{path}: {e}"))?;
        Ok(value)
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
        loop {
            let mut path = format!("{}?limit=1000", gvr.collection_path(namespace));
            if let Some(token) = &cont {
                path.push_str(&format!("&continue={}", url_encode(token)));
            }
            let doc = self.request_json(Method::GET, &path, None).await?;
            if rv.is_none() {
                rv = doc
                    .pointer("/metadata/resourceVersion")
                    .and_then(Value::as_str)
                    .map(|s| s.to_string());
            }
            if let Some(page) = doc.get("items").and_then(Value::as_array) {
                items.extend(page.iter().cloned());
            }
            cont = doc
                .pointer("/metadata/continue")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            if cont.is_none() {
                break;
            }
        }
        Ok((items, rv))
    }

    /// Watch a collection from a resourceVersion. Yields newline-delimited
    /// JSON watch events (`{"type":"ADDED|MODIFIED|DELETED|ERROR",...}`).
    pub async fn watch_stream(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        resource_version: &str,
    ) -> Result<impl futures::io::AsyncBufRead + Send + Unpin + 'static> {
        let path = format!(
            "{}?watch=true&resourceVersion={}&allowWatchBookmarks=true",
            gvr.collection_path(namespace),
            resource_version
        );
        let req = Request::builder()
            .method(Method::GET)
            .uri(&path)
            .header("accept", "application/json")
            .header("user-agent", user_agent())
            .body(Vec::new())?;
        let stream = self
            .client
            .request_stream(req)
            .await
            .map_err(|e| anyhow!("watch {}: {e}", gvr.resource))?;
        Ok(stream)
    }

    /// The underlying kube-rs client, for typed subresources (exec/attach).
    pub fn inner(&self) -> Client {
        self.client.clone()
    }

    pub async fn get(&self, gvr: &Gvr, namespace: Option<&str>, name: &str) -> Result<Value> {
        self.request_json(Method::GET, &gvr.object_path(namespace, name), None)
            .await
    }

    /// List with a field selector (e.g. pods on a node, events for an object).
    pub async fn list_field_selector(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: &str,
    ) -> Result<Vec<Value>> {
        let encoded = selector.replace('=', "%3D").replace(',', "%2C");
        let path = format!("{}?fieldSelector={encoded}", gvr.collection_path(namespace));
        let doc = self.request_json(Method::GET, &path, None).await?;
        Ok(doc
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    pub async fn list_label_selector(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: &str,
    ) -> Result<Vec<Value>> {
        let encoded = selector.replace('=', "%3D").replace(',', "%2C");
        let path = format!(
            "{}?labelSelector={encoded}&limit=1000",
            gvr.collection_path(namespace)
        );
        let doc = self.request_json(Method::GET, &path, None).await?;
        Ok(doc
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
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
        let path = format!("/api/v1/namespaces/{namespace}/pods/{pod}/eviction");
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
            .header("user-agent", user_agent())
            .header("content-type", "application/merge-patch+json")
            .body(serde_json::to_vec(&patch)?)?;
        let value: Value = self.client.request(req).await?;
        Ok(value)
    }

    /// Pod logs (tail, one-shot).
    pub async fn pod_logs(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        tail_lines: u32,
        previous: bool,
        since_seconds: Option<u64>,
    ) -> Result<String> {
        let mut path = format!(
            "/api/v1/namespaces/{namespace}/pods/{pod}/log?tailLines={tail_lines}&timestamps=false"
        );
        if let Some(c) = container {
            path.push_str(&format!("&container={c}"));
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
            .header("user-agent", user_agent())
            .body(Vec::new())?;
        let text = self
            .client
            .request_text(req)
            .await
            .map_err(|e| anyhow!("logs {namespace}/{pod}: {e}"))?;
        Ok(text)
    }

    /// Streaming pod logs (follow). Lines arrive as they are written.
    pub async fn pod_logs_stream(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        tail_lines: u32,
        timestamps: bool,
        since_seconds: Option<u64>,
    ) -> Result<impl futures::io::AsyncBufRead + Send + Unpin + 'static> {
        let mut path = format!(
            "/api/v1/namespaces/{namespace}/pods/{pod}/log?follow=true&tailLines={tail_lines}&timestamps={timestamps}"
        );
        if let Some(c) = container {
            path.push_str(&format!("&container={c}"));
        }
        if let Some(since) = since_seconds {
            path.push_str(&format!("&sinceSeconds={since}"));
        }
        let req = Request::builder()
            .method(Method::GET)
            .uri(&path)
            .header("accept", "application/json")
            .header("user-agent", user_agent())
            .body(Vec::new())?;
        let stream = self
            .client
            .request_stream(req)
            .await
            .map_err(|e| anyhow!("logs {namespace}/{pod}: {e}"))?;
        Ok(stream)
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
                        cpu_m += parse_cpu_millis(
                            c.pointer("/usage/cpu")
                                .and_then(Value::as_str)
                                .unwrap_or("0"),
                        );
                        mem_b += parse_memory_bytes(
                            c.pointer("/usage/memory")
                                .and_then(Value::as_str)
                                .unwrap_or("0"),
                        );
                    }
                }
                (format_cpu(cpu_m), format_memory(mem_b))
            } else {
                (
                    format_cpu(parse_cpu_millis(
                        item.pointer("/usage/cpu")
                            .and_then(Value::as_str)
                            .unwrap_or("0"),
                    )),
                    format_memory(parse_memory_bytes(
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

    pub async fn discover(&self) -> Result<Vec<(Gvr, bool, String)>> {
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
                let version = group
                    .pointer("/preferredVersion/version")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if name.is_empty() || version.is_empty() {
                    continue;
                }
                let path = format!("/apis/{name}/{version}");
                if let Ok(doc) = self.request_json(Method::GET, &path, None).await {
                    collect_discovery(&doc, name, version, &mut out);
                }
            }
        }
        Ok(out)
    }
}

fn collect_discovery(doc: &Value, group: &str, version: &str, out: &mut Vec<(Gvr, bool, String)>) {
    let Some(resources) = doc.get("resources").and_then(Value::as_array) else {
        return;
    };
    for res in resources {
        let name = res.get("name").and_then(Value::as_str).unwrap_or("");
        // Skip subresources (pods/log, deployments/scale, ...).
        if name.is_empty() || name.contains('/') {
            continue;
        }
        let verbs: Vec<&str> = res
            .get("verbs")
            .and_then(Value::as_array)
            .map(|v| v.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if !verbs.contains(&"list") {
            continue;
        }
        let namespaced = res
            .get("namespaced")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let kind = res
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        out.push((Gvr::new(group, version, name), namespaced, kind));
    }
}

/// Parse a k8s CPU quantity ("250m", "1", "1500m", "0.5") to millicores.
pub fn parse_cpu_millis(q: &str) -> f64 {
    if let Some(m) = q.strip_suffix('m') {
        m.parse().unwrap_or(0.0)
    } else if let Some(n) = q.strip_suffix('n') {
        n.parse::<f64>().unwrap_or(0.0) / 1_000_000.0
    } else if let Some(u) = q.strip_suffix('u') {
        u.parse::<f64>().unwrap_or(0.0) / 1_000.0
    } else {
        q.parse::<f64>().unwrap_or(0.0) * 1000.0
    }
}

/// Parse a k8s memory quantity ("128Mi", "1Gi", "500M", "1024") to bytes.
pub fn parse_memory_bytes(q: &str) -> f64 {
    const UNITS: &[(&str, f64)] = &[
        ("Ki", 1024.0),
        ("Mi", 1_048_576.0),
        ("Gi", 1_073_741_824.0),
        ("Ti", 1_099_511_627_776.0),
        ("K", 1e3),
        ("M", 1e6),
        ("G", 1e9),
        ("T", 1e12),
    ];
    for (suffix, mult) in UNITS {
        if let Some(v) = q.strip_suffix(suffix) {
            return v.parse::<f64>().unwrap_or(0.0) * mult;
        }
    }
    q.parse().unwrap_or(0.0)
}

pub fn format_cpu(millis: f64) -> String {
    if millis >= 1000.0 {
        format!("{:.1}", millis / 1000.0)
    } else {
        format!("{}m", millis.round() as i64)
    }
}

pub fn format_memory(bytes: f64) -> String {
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
    fn cpu_and_memory_quantities() {
        assert_eq!(parse_cpu_millis("250m"), 250.0);
        assert_eq!(parse_cpu_millis("2"), 2000.0);
        assert_eq!(parse_cpu_millis("1500000n"), 1.5);
        assert_eq!(format_cpu(250.0), "250m");
        assert_eq!(format_cpu(1500.0), "1.5");
        assert_eq!(parse_memory_bytes("128Mi"), 128.0 * 1024.0 * 1024.0);
        assert_eq!(format_memory(128.0 * 1024.0 * 1024.0), "128Mi");
        assert_eq!(format_memory(2.0 * 1024.0_f64.powi(3)), "2.0Gi");
    }
}

pub fn url_encode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// "30s", "2m", "500ms", or bare seconds.
pub fn parse_duration_secs(text: &str) -> Option<f64> {
    let text = text.trim();
    if let Some(v) = text.strip_suffix("ms") {
        return v.parse::<f64>().ok().map(|v| v / 1000.0);
    }
    if let Some(v) = text.strip_suffix('s') {
        return v.parse().ok();
    }
    if let Some(v) = text.strip_suffix('m') {
        return v.parse::<f64>().ok().map(|v| v * 60.0);
    }
    text.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_encoding() {
        assert_eq!(parse_duration_secs("30s"), Some(30.0));
        assert_eq!(parse_duration_secs("2m"), Some(120.0));
        assert_eq!(parse_duration_secs("500ms"), Some(0.5));
        assert_eq!(url_encode("a/b+c="), "a%2Fb%2Bc%3D");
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
            Some(base64_encode(b"CERTPEM").as_str())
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
pub struct ResizeTracker {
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
