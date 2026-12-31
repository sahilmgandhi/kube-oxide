// SPDX-License-Identifier: Apache-2.0
//! Logs reload, benchmark, node shell, helm/rbac/scan tools (split from tui.rs, #87).

use super::*;

#[allow(clippy::too_many_arguments)]
pub(crate) async fn reload_logs(
    app: &mut App,
    runtime: &mut Runtime,
    all_containers: bool,
    timestamps: bool,
    since_seconds: Option<u64>,
    previous: bool,
) {
    let Some((ns, name, containers)) = runtime.log_target.clone() else {
        return;
    };
    let containers: Vec<String> = if all_containers {
        // Containers of the log target pod, not whatever row the
        // selection has since moved to.
        let from_target = match &runtime.client {
            Some(client) if !runtime.demo => client
                .get(
                    &crate::resource::Gvr::new("", "v1", "pods"),
                    Some(&ns),
                    &name,
                )
                .await
                .ok()
                .and_then(|pod| {
                    crate::types::Pod::parse(&pod).spec.containers.map(|cs| {
                        cs.iter()
                            .filter_map(|c| c.name)
                            .map(|s| s.to_string())
                            .collect::<Vec<_>>()
                    })
                })
                .filter(|cs| !cs.is_empty()),
            _ => None,
        };
        from_target.unwrap_or_else(|| {
            if app
                .selected_obj()
                .is_some_and(|o| obj_name(o) == name && obj_namespace(o) == ns)
            {
                app.selected_containers()
            } else {
                containers.clone()
            }
        })
    } else {
        containers
    };
    runtime.stop_logs();
    if runtime.demo {
        reload_logs_demo(
            app,
            runtime,
            &ns,
            &name,
            &containers,
            timestamps,
            since_seconds,
            previous,
        );
        return;
    }
    let Some(client) = &runtime.client else {
        return;
    };
    if previous {
        // Previous-container logs are one-shot; t/a/0-6 reloads
        // must not silently switch to live logs (#156).
        let mut body = String::new();
        for container in &containers {
            match client
                .pod_logs_ts(
                    &ns,
                    &name,
                    Some(container),
                    Some(500),
                    true,
                    since_seconds,
                    timestamps,
                )
                .await
            {
                Ok(text) => {
                    if containers.len() > 1 {
                        for line in text.lines() {
                            body.push_str(&format!("[{container}] {line}\n"));
                        }
                    } else {
                        body.push_str(&text);
                    }
                }
                Err(e) => body.push_str(&format!("logs {container}: {e}\n")),
            }
        }
        let (wrap, fullscreen) = match &app.mode {
            Mode::Logs {
                wrap, fullscreen, ..
            } => (*wrap, *fullscreen),
            _ => (false, false),
        };
        app.show_logs(format!("Logs {ns}/{name} (previous)"), &body);
        if let Mode::Logs {
            timestamps: ts,
            wrap: w,
            since_seconds: ss,
            previous: p,
            fullscreen: fs,
            ..
        } = &mut app.mode
        {
            *ts = timestamps;
            *w = wrap;
            *ss = since_seconds;
            *p = true;
            *fs = fullscreen;
        }
        runtime.log_target = Some((ns, name, containers));
        return;
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(1024);
    runtime.log_rx = Some(rx);
    let mut set = tokio::task::JoinSet::new();
    for container in &containers {
        match client
            .pod_logs_stream(
                &ns,
                &name,
                Some(container),
                Some(500),
                timestamps,
                since_seconds,
                crate::client::MAX_LOG_LINE_BYTES,
            )
            .await
        {
            Ok(stream) => {
                let tx = tx.clone();
                let prefix = if containers.len() > 1 {
                    format!("[{container}] ")
                } else {
                    String::new()
                };
                set.spawn(async move {
                    use futures::StreamExt;
                    let mut lines = stream;
                    while let Some(Ok(line)) = lines.next().await {
                        if tx.send(format!("{prefix}{line}")).await.is_err() {
                            break;
                        }
                    }
                });
            }
            Err(e) => app.error = Some(format!("logs {container}: {e}")),
        }
    }
    runtime.log_task = Some(tokio::spawn(async move {
        // JoinSet: aborting this parent drops the set, which
        // aborts the per-container stream tasks instead of
        // detaching them.
        let mut set = set;
        while set.join_next().await.is_some() {}
    }));
    let (wrap, fullscreen) = match &app.mode {
        Mode::Logs {
            wrap, fullscreen, ..
        } => (*wrap, *fullscreen),
        _ => (false, false),
    };
    app.show_logs(format!("Logs {ns}/{name}"), "");
    if let Mode::Logs {
        timestamps: ts,
        wrap: w,
        since_seconds: ss,
        fullscreen: fs,
        ..
    } = &mut app.mode
    {
        *ts = timestamps;
        *w = wrap;
        *ss = since_seconds;
        *fs = fullscreen;
    }
    runtime.log_target = Some((ns, name, containers));
}

#[allow(clippy::too_many_arguments)]
fn reload_logs_demo(
    app: &mut App,
    _runtime: &mut Runtime,
    ns: &str,
    name: &str,
    containers: &[String],
    timestamps: bool,
    since_seconds: Option<u64>,
    previous: bool,
) {
    let body = containers
        .iter()
        .map(|c| format!("[{c}] {}", demo::demo_logs(name)))
        .collect::<Vec<_>>()
        .join("\n");
    let (wrap, fullscreen) = match &app.mode {
        Mode::Logs {
            wrap, fullscreen, ..
        } => (*wrap, *fullscreen),
        _ => (false, false),
    };
    app.show_logs(format!("Logs {ns}/{name}"), &body);
    if let Mode::Logs {
        timestamps: ts,
        wrap: w,
        since_seconds: ss,
        previous: p,
        fullscreen: fs,
        ..
    } = &mut app.mode
    {
        *ts = timestamps;
        *w = wrap;
        *ss = since_seconds;
        *p = previous;
        *fs = fullscreen;
    }
}

/// Parse a benchmark target: `http://host[:port][/path]` (bare
/// host[:port][/path] also accepted). Rejects other schemes,
/// userinfo (`svc@evil` host spoofing), fragments, and any
/// non-ASCII/control/whitespace (header injection, bidi spoof).
fn parse_benchmark_url(url: &str) -> Option<(String, String)> {
    if url.is_empty()
        || url.len() > 2048
        || !url.is_ascii()
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
        || url.contains('#')
    {
        return None;
    }
    let rest = match url.strip_prefix("http://") {
        Some(rest) => rest,
        None if url.contains("://") => return None,
        None => url,
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    // Split host/port, honoring [ipv6]:port.
    let (host, port) = if let Some(end) = authority.find(']') {
        let (host, tail) = authority.split_at(end + 1);
        match tail.strip_prefix(':') {
            Some(port) => (host, Some(port)),
            None if tail.is_empty() => (host, None),
            None => return None,
        }
    } else {
        match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    if host.is_empty()
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '[' | ']' | ':'))
    {
        return None;
    }
    let port: u16 = match port {
        Some(port) => port.parse().ok().filter(|p| *p > 0)?,
        None => 80,
    };
    Some((format!("{host}:{port}"), path.to_string()))
}

pub(crate) async fn benchmark(app: &mut App, url: &str) {
    // hey-style: 200 requests, 10 concurrent, report latency percentiles.
    let Some((hostport, path)) = parse_benchmark_url(url) else {
        app.error = Some(format!(
            "benchmark URL must be http://host[:port][/path] with no userinfo: {url}"
        ));
        return;
    };
    let url = url.to_string();
    app.status = format!("benchmarking {url} ...");
    let result = tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        use std::net::ToSocketAddrs;
        // Resolve once; connect with a timeout so a black-holed
        // target cannot hang the TUI in spawn_blocking forever.
        let addr = hostport
            .to_socket_addrs()
            .ok()
            .and_then(|mut addrs| addrs.next());
        // 200 requests, 10 concurrent workers (hey-style).
        let started = std::time::Instant::now();
        let (mut latencies, errors) = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..10)
                .map(|_| {
                    let hostport = &hostport;
                    let path = &path;
                    scope.spawn(move || {
                        let mut lat = Vec::new();
                        let mut errs = 0usize;
                        for _ in 0..20 {
                            let req_start = std::time::Instant::now();
                            let connected = addr.and_then(|addr| {
                                std::net::TcpStream::connect_timeout(
                                    &addr,
                                    Duration::from_secs(5),
                                )
                                .ok()
                            });
                            match connected {
                                Some(mut stream) => {
                                    let _ =
                                        stream.set_read_timeout(Some(Duration::from_secs(5)));
                                    let request = format!(
                                        "GET {path} HTTP/1.0\r\nHost: {hostport}\r\nConnection: close\r\n\r\n"
                                    );
                                    if stream.write_all(request.as_bytes()).is_err() {
                                        errs += 1;
                                        continue;
                                    }
                                    let mut buf = Vec::new();
                                    // Cap the response: a target
                                    // streaming forever must not OOM.
                                    let _ = Read::take(&mut stream, 64 * 1024)
                                        .read_to_end(&mut buf);
                                    if buf.starts_with(b"HTTP/") {
                                        lat.push(req_start.elapsed().as_secs_f64() * 1000.0);
                                    } else {
                                        errs += 1;
                                    }
                                }
                                None => errs += 1,
                            }
                        }
                        (lat, errs)
                    })
                })
                .collect();
            let mut all_lat = Vec::new();
            let mut all_errs = 0usize;
            for handle in handles {
                if let Ok((lat, errs)) = handle.join() {
                    all_lat.extend(lat);
                    all_errs += errs;
                }
            }
            (all_lat, all_errs)
        });
        let total = started.elapsed().as_secs_f64();
        latencies.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let pct = |p: f64| -> f64 {
            if latencies.is_empty() {
                0.0
            } else {
                latencies[((latencies.len() as f64 * p) as usize).min(latencies.len() - 1)]
            }
        };
        format!(
            "Benchmark {url}\nrequests: 200  concurrency: 10  errors: {errors}\n             total: {total:.2}s  rps: {:.1}\n             latency ms: p50 {:.1}  p90 {:.1}  p99 {:.1}  max {:.1}",
            200.0 / total.max(0.001),
            pct(0.50),
            pct(0.90),
            pct(0.99),
            latencies.last().copied().unwrap_or(0.0)
        )
    })
    .await;
    match result {
        Ok(body) => app.show_text("Benchmark".into(), &body),
        Err(e) => app.error = Some(format!("benchmark: {e}")),
    }
}

/// Node-shell debug pod from `k9s.shellPod` (#153): configured
/// image/namespace/command/args/labels/pull secrets/limits, host
/// `/` mounted read-only at `/host` unless disabled.
pub(crate) fn node_shell_pod(
    cfg: &crate::config::ShellPodConfig,
    node_name: &str,
    pod_name: &str,
) -> serde_json::Value {
    let mut labels: serde_json::Map<String, serde_json::Value> = cfg
        .labels
        .iter()
        .map(|(k, v)| (k.clone(), serde_json::json!(v)))
        .collect();
    labels.insert(
        "app.kubernetes.io/managed-by".into(),
        serde_json::json!("kube-oxide"),
    );
    labels.insert("kube-oxide/node-shell".into(), serde_json::json!("true"));
    let (command, args) = if cfg.command.is_empty() && cfg.args.is_empty() {
        (vec!["sleep".to_string()], vec!["3600".to_string()])
    } else {
        (cfg.command.clone(), cfg.args.clone())
    };
    let mut container = serde_json::json!({
        "name": "shell",
        "image": cfg.image,
        "command": command,
        "args": args,
        "securityContext": {"privileged": true},
    });
    let limits: std::collections::BTreeMap<_, _> = cfg
        .limits
        .iter()
        .filter(|(_, v)| crate::config::valid_quantity(v))
        .collect();
    if !limits.is_empty() {
        container["resources"] = serde_json::json!({"limits": limits});
    }
    let mut spec = serde_json::json!({
        "nodeName": node_name,
        "hostNetwork": true,
        "hostPID": true,
        "restartPolicy": "Never",
        "tolerations": [{"operator": "Exists"}],
        "containers": [container],
    });
    if !cfg.image_pull_secrets.is_empty() {
        spec["imagePullSecrets"] = serde_json::json!(
            cfg.image_pull_secrets
                .iter()
                .map(|name| serde_json::json!({"name": name}))
                .collect::<Vec<_>>()
        );
    }
    if cfg.host_path_volume {
        spec["containers"][0]["volumeMounts"] =
            serde_json::json!([{"name": "host", "mountPath": "/host", "readOnly": true}]);
        spec["volumes"] = serde_json::json!([{"name": "host", "hostPath": {"path": "/"}}]);
    }
    serde_json::json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {"name": pod_name, "namespace": cfg.namespace, "labels": labels},
        "spec": spec,
    })
}

pub(crate) async fn node_shell(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
) -> Result<()> {
    let Some(node) = app.selected_obj().cloned() else {
        return Ok(());
    };
    let node_name = obj_name(&node).to_string();
    if runtime.demo {
        app.status = "demo mode has no node shell".into();
        return Ok(());
    }
    let Some(client) = runtime.client.clone() else {
        return Ok(());
    };
    let pod_name = format!(
        "kube-oxide-node-shell-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );
    let namespace = app.shell_pod.namespace.clone();
    let pod = node_shell_pod(&app.shell_pod, &node_name, &pod_name);
    let pods_gvr = crate::resource::Gvr::new("", "v1", "pods");
    app.status = format!("starting node shell pod on {node_name} ...");
    terminal.draw(|frame| crate::ui::draw(frame, app))?;
    if let Err(e) = client.create(&pods_gvr, Some(&namespace), pod).await {
        app.error = Some(format!("node shell pod: {e}"));
        return Ok(());
    }
    // Wait for Running (up to ~60s).
    let mut running = false;
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if let Ok(current) = client.get(&pods_gvr, Some(&namespace), &pod_name).await
            && crate::types::Pod::parse(&current).status.phase == Some("Running")
        {
            running = true;
            break;
        }
    }
    let mut shell_result = Ok(());
    if running {
        app.synthetic_context = Some(serde_json::json!({
            "metadata": {"name": pod_name, "namespace": namespace, "labels": {"app.kubernetes.io/managed-by": "kube-oxide", "kube-oxide/node-shell": "true"}},
            "spec": {"containers": [{"name": "shell"}]}
        }));
        // Capture, don't `?`: the privileged debug pod must be
        // deleted even when the shell session errors.
        shell_result = shell_or_attach(terminal, app, runtime, Some("shell".into()), false).await;
        app.synthetic_context = None;
    } else {
        app.error = Some("node shell pod did not reach Running".into());
    }
    match client.delete(&pods_gvr, Some(&namespace), &pod_name).await {
        Ok(()) => {
            app.status = format!("node shell on {node_name} done, debug pod deleted");
        }
        Err(e) => {
            app.error = Some(format!("node shell debug pod {pod_name} NOT deleted: {e}"));
        }
    }
    // Shell failure flashes in the TUI, never exits it (#154);
    // load() clears app.error, so restore it afterwards.
    if let Err(e) = shell_result
        && app.error.is_none()
    {
        app.error = Some(e.to_string());
    }
    let error = app.error.take();
    load(app, runtime).await;
    if error.is_some() {
        app.error = error;
    }
    Ok(())
}

pub(crate) async fn config_mtime(cli: &Cli) -> Option<std::time::SystemTime> {
    // Includes per-cluster/per-context overrides: a readOnly
    // flip there must hot-reload like a top-level one.
    let (cluster, context) = config_identity(cli);
    let paths = crate::config::config_watch_files_for(cluster.as_deref(), context.as_deref());
    // Stats in parallel, not 54+ sequential awaits.
    futures::future::join_all(paths.iter().map(tokio::fs::metadata))
        .await
        .into_iter()
        .filter_map(|meta| meta.ok()?.modified().ok())
        .max()
}

pub(crate) async fn helm_release_for_row(
    app: &App,
    runtime: &Runtime,
) -> Option<(String, String, crate::types::HelmRelease)> {
    let row = app.selected_synthetic()?;
    let (ns, name) = (row.first()?.clone(), row.get(1)?.clone());
    let revision: Option<u64> = row.get(3).and_then(|r| r.parse().ok());
    let secrets = list_or_demo_selector(
        runtime,
        "",
        "v1",
        "secrets",
        Some(&ns),
        &format!("owner=helm,name={name}"),
    )
    .await;
    for secret in &secrets {
        let secret_typed = crate::types::Secret::parse(secret);
        if secret_typed.type_ != Some("helm.sh/release.v1") {
            continue;
        }
        if let Some(release) = secret_typed
            .data_value("release")
            .and_then(decode_helm_release)
        {
            let typed = crate::types::HelmRelease::parse(&release);
            if typed.name.as_deref() == Some(name.as_str())
                && revision.is_none_or(|rev| typed.version == Some(rev))
            {
                return Some((ns, name, typed));
            }
        }
    }
    None
}

pub(crate) async fn helm_values(app: &mut App, runtime: &mut Runtime) {
    match helm_release_for_row(app, runtime).await {
        Some((ns, name, release)) => {
            // config is arbitrary user values: Value by design.
            let values = release.config.clone().unwrap_or(serde_json::json!({}));
            let yaml = crate::yaml::to_string(&values).unwrap_or_default();
            app.show_text(format!("Helm values {ns}/{name}"), &yaml);
        }
        None => app.error = Some("helm release not found/decodable".into()),
    }
}

pub(crate) async fn helm_rollback(app: &mut App, runtime: &mut Runtime) {
    let Some(row) = app.selected_synthetic() else {
        return;
    };
    let (Some(ns), Some(name)) = (row.first().cloned(), row.get(1).cloned()) else {
        return;
    };
    if runtime.demo {
        app.set_toast(format!("helm rollback {ns}/{name} (demo)"));
        return;
    }
    // Internal rollback (#83): same implementation as
    // `helm-oxide rollback`, over the session's own client, so
    // kubeconfig/context/token handling cannot diverge and no
    // external `helm` binary is needed.
    let Some(client) = runtime.client.clone() else {
        app.error = Some("helm rollback: not connected".into());
        return;
    };
    // In history view, B rolls back to the selected revision;
    // in the release list, to the previous one (target 0).
    let target = if app.special == Some(SpecialView::HelmHistory) {
        row.get(3).and_then(|r| r.parse().ok()).unwrap_or(0)
    } else {
        0
    };
    match crate::helm::cli::helm_rollback_release(
        &client,
        &ns,
        &name,
        target,
        crate::helm::cli::RollbackOpts {
            hook_timeout: 300,
            ..Default::default()
        },
    )
    .await
    {
        Ok(()) => {
            app.set_toast(format!("helm rollback {ns}/{name} done"));
            load(app, runtime).await;
        }
        Err(e) => app.error = Some(format!("helm rollback: {e}")),
    }
}

pub(crate) async fn rbac_policy(app: &mut App, runtime: &mut Runtime) {
    let Some(row) = app.selected_synthetic() else {
        return;
    };
    // Row: KIND SUBJECT ROLE NAMESPACE BINDING
    let role = row.get(2).cloned().unwrap_or_default();
    let ns = row.get(3).cloned().unwrap_or_default();
    let mut body = String::new();
    // A namespaced binding references a Role in its namespace or
    // a ClusterRole; a cluster binding only a ClusterRole. Never
    // list Roles across all namespaces and take a same-named one.
    let scopes: Vec<(&str, Option<&str>)> = if ns.is_empty() {
        vec![("clusterroles", None)]
    } else {
        vec![("roles", Some(ns.as_str())), ("clusterroles", None)]
    };
    for (resource, scope) in scopes {
        if !body.is_empty() {
            break;
        }
        let roles = list_or_demo(runtime, "rbac.authorization.k8s.io", "v1", resource, scope).await;
        for candidate in roles {
            if obj_name(&candidate) == role
                && (resource == "clusterroles" || obj_namespace(&candidate) == ns)
            {
                let mut candidate = candidate;
                if app.readonly {
                    crate::agent::redact_secrets_known(
                        &mut candidate,
                        Some(if resource == "roles" {
                            "Role"
                        } else {
                            "ClusterRole"
                        }),
                    );
                }
                body = crate::yaml::to_string(&candidate).unwrap_or_default();
                break;
            }
        }
    }
    if body.is_empty() {
        body = format!("role {role} not found (demo has no Role objects)");
    }
    app.show_text(format!("Policy {role}"), &body);
}

pub(crate) async fn scan_image(app: &mut App) {
    let Some(row) = app.selected_synthetic() else {
        return;
    };
    let Some(image) = row.get(3).cloned() else {
        return;
    };
    for (tool, args) in [
        ("trivy", vec!["image", "--quiet", "--", image.as_str()]),
        ("grype", vec!["--", image.as_str()]),
    ] {
        let mut cmd = tokio::process::Command::new(tool);
        cmd.args(&args).env_remove("KUBE_OXIDE_TOKEN");
        match run_capped(cmd, Duration::from_secs(600)).await {
            Ok((_status, body)) => {
                app.show_text(format!("Scan {image} ({tool})"), &body);
                return;
            }
            // Tool not installed: try the next scanner. A timeout
            // or spawn failure is reported, not retried blindly.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                app.error = Some(format!("scan {image} ({tool}): {e}"));
                return;
            }
        }
    }
    app.error = Some("image scan needs trivy or grype on PATH".into());
}

#[cfg(test)]
mod benchmark_tests {
    use super::parse_benchmark_url;

    #[test]
    fn benchmark_url_validation() {
        assert_eq!(
            parse_benchmark_url("http://web.default.svc:8080/healthz"),
            Some(("web.default.svc:8080".into(), "/healthz".into()))
        );
        assert_eq!(
            parse_benchmark_url("web:80"),
            Some(("web:80".into(), "/".into()))
        );
        assert_eq!(
            parse_benchmark_url("http://[::1]:8080/"),
            Some(("[::1]:8080".into(), "/".into()))
        );
        for bad in [
            "https://web/",
            "http://svc@evil.example/",
            "http://web:99999/",
            "http://web:0/",
            "http://web/\r\nHost: evil",
            "http://web\u{202e}.evil/",
            "http:///path",
            "",
        ] {
            assert!(parse_benchmark_url(bad).is_none(), "{bad:?}");
        }
    }
}

#[cfg(test)]
mod node_shell_tests {
    use super::*;

    #[test]
    fn issue_153_node_shell_pod_uses_shell_pod_config() {
        let mut cfg = crate::config::ShellPodConfig::default();
        // Default: host / mounted read-only.
        let pod = node_shell_pod(&cfg, "node1", "shell-1");
        assert_eq!(
            pod.pointer("/spec/containers/0/volumeMounts/0/readOnly"),
            Some(&serde_json::json!(true))
        );
        cfg.image = "internal.reg/debug:1".into();
        cfg.namespace = "ops".into();
        cfg.command = vec!["sleep".into()];
        cfg.args = vec!["7200".into()];
        cfg.labels.insert("team".into(), "core".into());
        cfg.image_pull_secrets = vec!["regcred".into()];
        cfg.limits.insert("cpu".into(), "500m".into());
        let pod = node_shell_pod(&cfg, "node1", "shell-1");
        assert_eq!(pod["metadata"]["namespace"], "ops");
        assert_eq!(pod["metadata"]["labels"]["team"], "core");
        assert_eq!(
            pod.pointer("/spec/containers/0/image").unwrap(),
            "internal.reg/debug:1"
        );
        assert_eq!(pod.pointer("/spec/containers/0/args/0").unwrap(), "7200");
        assert_eq!(
            pod.pointer("/spec/imagePullSecrets/0/name").unwrap(),
            "regcred"
        );
        assert_eq!(
            pod.pointer("/spec/containers/0/resources/limits/cpu")
                .unwrap(),
            "500m"
        );
        cfg.host_path_volume = false;
        let pod = node_shell_pod(&cfg, "node1", "shell-1");
        assert!(pod.pointer("/spec/volumes").is_none());
    }
}
