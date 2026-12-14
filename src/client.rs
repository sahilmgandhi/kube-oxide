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
        let mut config = match Config::from_kubeconfig(&options).await {
            Ok(cfg) => cfg,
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
        if let Some(token) = &cli.token {
            config.auth_info.token = Some(token.clone().into());
        }
        if let Some(ns) = &cli.namespace {
            config.default_namespace = ns.clone();
        }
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

    async fn request_json(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let mut builder = Request::builder().method(method).uri(path);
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
        let path = format!("{}?limit=10000", gvr.collection_path(namespace));
        let doc = self.request_json(Method::GET, &path, None).await?;
        let rv = doc
            .pointer("/metadata/resourceVersion")
            .and_then(Value::as_str)
            .map(|s| s.to_string());
        let items = doc
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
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
        let req = Request::builder()
            .method(Method::GET)
            .uri(&path)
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
    ) -> Result<impl futures::io::AsyncBufRead + Send + Unpin + 'static> {
        let mut path = format!(
            "/api/v1/namespaces/{namespace}/pods/{pod}/log?follow=true&tailLines={tail_lines}&timestamps={timestamps}"
        );
        if let Some(c) = container {
            path.push_str(&format!("&container={c}"));
        }
        let req = Request::builder()
            .method(Method::GET)
            .uri(&path)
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
            stderr: true,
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
            stderr: true,
            tty: true,
            ..AttachParams::default()
        };
        let attached = pods
            .attach(pod, &params)
            .await
            .map_err(|e| anyhow!("attach {namespace}/{pod}: {e}"))?;
        Ok(attached)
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
