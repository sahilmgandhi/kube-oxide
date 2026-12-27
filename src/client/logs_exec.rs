use super::*;

impl KubeClient {
    /// Pod logs (tail, one-shot) for TUI/agent surfaces: lines
    /// capped at `MAX_LOG_LINE_BYTES` and the whole body at
    /// 16 MiB, enforced while streaming rather than after
    /// buffering the response whole.
    pub async fn pod_logs(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        tail_lines: Option<u32>,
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
    // Mirrors the kubectl log flag set; bundling would diverge
    // from the sibling pod_logs* signatures.
    #[allow(clippy::too_many_arguments)]
    pub async fn pod_logs_full(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        tail_lines: Option<u32>,
        previous: bool,
        since_seconds: Option<u64>,
        timestamps: bool,
        since_time: Option<&str>,
        limit_bytes: Option<u64>,
    ) -> Result<String> {
        self.pod_logs_capped_extra(
            namespace,
            pod,
            container,
            tail_lines,
            previous,
            since_seconds,
            timestamps,
            MAX_CLI_LOG_LINE_BYTES,
            None,
            since_time,
            limit_bytes,
        )
        .await
    }

    // Mirrors the kubectl log flag set; bundling would diverge
    // from the sibling pod_logs* signatures.
    #[allow(clippy::too_many_arguments)]
    pub async fn pod_logs_ts(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        tail_lines: Option<u32>,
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
    pub(crate) async fn pod_logs_capped(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        tail_lines: Option<u32>,
        previous: bool,
        since_seconds: Option<u64>,
        timestamps: bool,
        max_line_bytes: usize,
        max_total_bytes: Option<usize>,
    ) -> Result<String> {
        self.pod_logs_capped_extra(
            namespace,
            pod,
            container,
            tail_lines,
            previous,
            since_seconds,
            timestamps,
            max_line_bytes,
            max_total_bytes,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn pod_logs_capped_extra(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        tail_lines: Option<u32>,
        previous: bool,
        since_seconds: Option<u64>,
        timestamps: bool,
        max_line_bytes: usize,
        max_total_bytes: Option<usize>,
        since_time: Option<&str>,
        limit_bytes: Option<u64>,
    ) -> Result<String> {
        use futures::StreamExt;
        // Omit tailLines when unset/-1 (#144): sending
        // 4294967295 is not upstream behavior.
        let mut path = format!(
            "/api/v1/namespaces/{}/pods/{}/log?timestamps={timestamps}",
            encode_segment(namespace),
            encode_segment(pod)
        );
        if let Some(tail) = tail_lines {
            path.push_str(&format!("&tailLines={tail}"));
        }
        if let Some(c) = container {
            path.push_str(&format!("&container={}", url_encode(c)));
        }
        if previous {
            path.push_str("&previous=true");
        }
        if let Some(since) = since_seconds {
            path.push_str(&format!("&sinceSeconds={since}"));
        }
        if let Some(since_time) = since_time {
            path.push_str(&format!("&sinceTime={}", url_encode(since_time)));
        }
        if let Some(limit) = limit_bytes {
            path.push_str(&format!("&limitBytes={limit}"));
        }
        let req = Request::builder()
            .method(Method::GET)
            .uri(&path)
            .header("accept", "application/json")
            .body(Vec::new())?;
        let stream = self
            .current_client()
            .await?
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
        tail_lines: Option<u32>,
        timestamps: bool,
        since_seconds: Option<u64>,
        max_line_bytes: usize,
    ) -> Result<impl futures::Stream<Item = std::io::Result<String>> + Send + Unpin + 'static> {
        self.pod_logs_stream_full(
            namespace,
            pod,
            container,
            tail_lines,
            timestamps,
            since_seconds,
            max_line_bytes,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn pod_logs_stream_full(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        tail_lines: Option<u32>,
        timestamps: bool,
        since_seconds: Option<u64>,
        max_line_bytes: usize,
        since_time: Option<&str>,
        limit_bytes: Option<u64>,
    ) -> Result<impl futures::Stream<Item = std::io::Result<String>> + Send + Unpin + 'static> {
        let mut path = format!(
            "/api/v1/namespaces/{}/pods/{}/log?follow=true&timestamps={timestamps}",
            encode_segment(namespace),
            encode_segment(pod)
        );
        if let Some(tail) = tail_lines {
            path.push_str(&format!("&tailLines={tail}"));
        }
        if let Some(c) = container {
            path.push_str(&format!("&container={}", url_encode(c)));
        }
        if let Some(since) = since_seconds {
            path.push_str(&format!("&sinceSeconds={since}"));
        }
        if let Some(since_time) = since_time {
            path.push_str(&format!("&sinceTime={}", url_encode(since_time)));
        }
        if let Some(limit) = limit_bytes {
            path.push_str(&format!("&limitBytes={limit}"));
        }
        let req = Request::builder()
            .method(Method::GET)
            .uri(&path)
            .header("accept", "application/json")
            .body(Vec::new())?;
        let stream = self
            .current_client()
            .await?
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
        let pods: Api<Pod> = Api::namespaced(self.current_client().await?, namespace);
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
        self.exec_command_io(namespace, pod, container, command, tty, true)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn exec_command_io(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        command: &[String],
        tty: bool,
        stdin: bool,
    ) -> Result<kube::api::AttachedProcess> {
        use k8s_openapi::api::core::v1::Pod;
        use kube::api::{Api, AttachParams};
        let pods: Api<Pod> = Api::namespaced(self.current_client().await?, namespace);
        let params = AttachParams {
            container: container.map(|c| c.to_string()),
            stdin,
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
        self.attach_with(namespace, pod, container, true, true)
            .await
    }

    /// Attach honoring `-i`/`-t`: a non-TTY container attached
    /// with tty=true never delivers stdin and hangs (#118).
    pub async fn attach_with(
        &self,
        namespace: &str,
        pod: &str,
        container: Option<&str>,
        stdin: bool,
        tty: bool,
    ) -> Result<kube::api::AttachedProcess> {
        use k8s_openapi::api::core::v1::Pod;
        use kube::api::{Api, AttachParams};
        let pods: Api<Pod> = Api::namespaced(self.current_client().await?, namespace);
        let params = AttachParams {
            container: container.map(|c| c.to_string()),
            stdin,
            stdout: true,
            stderr: !tty, // tty merges stderr into stdout
            tty,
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
        let pods: Api<Pod> = Api::namespaced(self.current_client().await?, namespace);
        let forwarder = pods
            .portforward(pod, &[port])
            .await
            .map_err(|e| anyhow!("port-forward {namespace}/{pod}:{port}: {e}"))?;
        Ok(forwarder)
    }

    /// Pod/node metrics from metrics-server, keyed by "namespace/name"
    /// (pods) or "name" (nodes) -> (cpu, memory) display strings.
    /// Per-container pod metrics: (ns, pod, container, cpu, mem).
    #[allow(dead_code)] // error-swallowing wrapper kept for TUI callers
    pub async fn metrics_containers(
        &self,
        namespace: Option<&str>,
    ) -> Vec<(String, String, String, String, String)> {
        self.metrics_containers_result(namespace)
            .await
            .unwrap_or_default()
    }

    /// Metrics with errors propagated: `top` must not turn a
    /// 401/403/network failure into "Metrics API not available"
    /// (#120). TUI surfaces keep the swallowing wrapper above.
    pub async fn metrics_containers_result(
        &self,
        namespace: Option<&str>,
    ) -> Result<Vec<(String, String, String, String, String)>> {
        let gvr = Gvr::new("metrics.k8s.io", "v1beta1", "pods");
        let mut out = Vec::new();
        let items = self.list(&gvr, namespace).await?;
        for item in &items {
            let metrics = PodMetrics::parse(item);
            let pod = metrics.metadata.name.unwrap_or("");
            let ns = metrics.metadata.namespace.unwrap_or("");
            if let Some(containers) = &metrics.containers {
                for c in containers {
                    out.push((
                        ns.to_string(),
                        pod.to_string(),
                        c.name.unwrap_or("").to_string(),
                        format_cpu_millis(crate::util::parse_cpu_millis(
                            c.usage.cpu.unwrap_or("0"),
                        )),
                        format_memory(crate::util::parse_memory_bytes(
                            c.usage.memory.unwrap_or("0"),
                        )),
                    ));
                }
            }
        }
        out.sort();
        Ok(out)
    }

    pub async fn metrics(
        &self,
        kind: &str,
        namespace: Option<&str>,
    ) -> std::collections::HashMap<String, (String, String)> {
        self.metrics_result(kind, namespace)
            .await
            .unwrap_or_default()
    }

    pub async fn metrics_result(
        &self,
        kind: &str,
        namespace: Option<&str>,
    ) -> Result<std::collections::HashMap<String, (String, String)>> {
        let gvr = Gvr::new("metrics.k8s.io", "v1beta1", kind);
        let mut out = std::collections::HashMap::new();
        let items = self.list(&gvr, namespace).await?;
        for item in &items {
            let pod_metrics = PodMetrics::parse(item);
            let name = pod_metrics.metadata.name.unwrap_or("").to_string();
            let ns = pod_metrics.metadata.namespace.unwrap_or("");
            let key = if ns.is_empty() {
                name
            } else {
                format!("{ns}/{name}")
            };
            let (cpu, mem) = if kind == "pods" {
                let mut cpu_m = 0.0;
                let mut mem_b = 0.0;
                if let Some(containers) = &pod_metrics.containers {
                    for c in containers {
                        cpu_m += crate::util::parse_cpu_millis(c.usage.cpu.unwrap_or("0"));
                        mem_b += crate::util::parse_memory_bytes(c.usage.memory.unwrap_or("0"));
                    }
                }
                (format_cpu_millis(cpu_m), format_memory(mem_b))
            } else {
                let usage = NodeMetrics::parse(item).usage;
                (
                    format_cpu_millis(crate::util::parse_cpu_millis(usage.cpu.unwrap_or("0"))),
                    format_memory(crate::util::parse_memory_bytes(usage.memory.unwrap_or("0"))),
                )
            };
            out.insert(key, (cpu, mem));
        }
        Ok(out)
    }
}
