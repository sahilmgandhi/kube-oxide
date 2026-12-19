// SPDX-License-Identifier: Apache-2.0
//! Logs reload, benchmark, node shell, helm/rbac/scan tools (split from tui.rs, #87).

use super::*;

pub(crate) async fn reload_logs(
    app: &mut App,
    runtime: &mut Runtime,
    all_containers: bool,
    timestamps: bool,
    since_seconds: Option<u64>,
) {
    let Some((ns, name, containers)) = runtime.log_target.clone() else {
        return;
    };
    let containers: Vec<String> = if all_containers {
        app.selected_containers()
    } else {
        containers
    };
    runtime.stop_logs();
    if runtime.demo {
        let body = containers
            .iter()
            .map(|c| format!("[{c}] {}", demo::demo_logs(&name)))
            .collect::<Vec<_>>()
            .join("\n");
        let wrap = matches!(&app.mode, Mode::Logs { wrap: true, .. });
        app.show_logs(format!("Logs {ns}/{name}"), &body);
        if let Mode::Logs {
            timestamps: ts,
            wrap: w,
            since_seconds: ss,
            ..
        } = &mut app.mode
        {
            *ts = timestamps;
            *w = wrap;
            *ss = since_seconds;
        }
        return;
    }
    let Some(client) = &runtime.client else {
        return;
    };
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(1024);
    runtime.log_rx = Some(rx);
    let mut tasks = Vec::new();
    for container in &containers {
        match client
            .pod_logs_stream(&ns, &name, Some(container), 500, timestamps, since_seconds)
            .await
        {
            Ok(stream) => {
                let tx = tx.clone();
                let prefix = if containers.len() > 1 {
                    format!("[{container}] ")
                } else {
                    String::new()
                };
                tasks.push(tokio::spawn(async move {
                    use futures::StreamExt;
                    use futures::io::AsyncBufReadExt;
                    let mut lines = stream.lines();
                    while let Some(Ok(line)) = lines.next().await {
                        if tx.send(format!("{prefix}{line}")).await.is_err() {
                            break;
                        }
                    }
                }));
            }
            Err(e) => app.error = Some(format!("logs {container}: {e}")),
        }
    }
    runtime.log_task = Some(tokio::spawn(async move {
        for task in tasks {
            let _ = task.await;
        }
    }));
    let wrap = matches!(&app.mode, Mode::Logs { wrap: true, .. });
    app.show_logs(format!("Logs {ns}/{name}"), "");
    if let Mode::Logs {
        timestamps: ts,
        wrap: w,
        since_seconds: ss,
        ..
    } = &mut app.mode
    {
        *ts = timestamps;
        *w = wrap;
        *ss = since_seconds;
    }
    runtime.log_target = Some((ns, name, containers));
}

pub(crate) async fn benchmark(app: &mut App, url: &str) {
    // hey-style: 200 requests, 10 concurrent, report latency percentiles.
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        app.error = Some("benchmark URL must not contain whitespace/control characters".into());
        return;
    }
    let url = url.to_string();
    app.status = format!("benchmarking {url} ...");
    let result = tokio::task::spawn_blocking(move || {
        use std::io::{Read, Write};
        let parsed = url
            .strip_prefix("http://")
            .unwrap_or(&url)
            .trim_end_matches('/')
            .to_string();
        let (hostport, path) = match parsed.split_once('/') {
            Some((h, p)) => (h.to_string(), format!("/{p}")),
            None => (parsed.clone(), "/".to_string()),
        };
        let hostport = if hostport.contains(':') {
            hostport
        } else {
            format!("{hostport}:80")
        };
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
                            match std::net::TcpStream::connect(hostport) {
                                Ok(mut stream) => {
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
                                    let _ = stream.read_to_end(&mut buf);
                                    if buf.starts_with(b"HTTP/") {
                                        lat.push(req_start.elapsed().as_secs_f64() * 1000.0);
                                    } else {
                                        errs += 1;
                                    }
                                }
                                Err(_) => errs += 1,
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
    let pod = serde_json::json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {"name": pod_name, "namespace": "default", "labels": {"app.kubernetes.io/managed-by": "kube-oxide", "kube-oxide/node-shell": "true"}},
        "spec": {
            "nodeName": node_name,
            "hostNetwork": true,
            "hostPID": true,
            "restartPolicy": "Never",
            "tolerations": [{"operator": "Exists"}],
            "containers": [{
                "name": "shell",
                "image": "busybox:1.37",
                "command": ["sleep", "3600"],
                "securityContext": {"privileged": true},
                "volumeMounts": [{"name": "host", "mountPath": "/host"}]
            }],
            "volumes": [{"name": "host", "hostPath": {"path": "/"}}]
        }
    });
    let pods_gvr = crate::resource::Gvr::new("", "v1", "pods");
    app.status = format!("starting node shell pod on {node_name} ...");
    terminal.draw(|frame| crate::ui::draw(frame, app))?;
    if let Err(e) = client.create(&pods_gvr, Some("default"), pod).await {
        app.error = Some(format!("node shell pod: {e}"));
        return Ok(());
    }
    // Wait for Running (up to ~60s).
    let mut running = false;
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if let Ok(current) = client.get(&pods_gvr, Some("default"), &pod_name).await
            && current.pointer("/status/phase").and_then(|v| v.as_str()) == Some("Running")
        {
            running = true;
            break;
        }
    }
    if running {
        app.synthetic_context = Some(serde_json::json!({
            "metadata": {"name": pod_name, "namespace": "default", "labels": {"app.kubernetes.io/managed-by": "kube-oxide", "kube-oxide/node-shell": "true"}},
            "spec": {"containers": [{"name": "shell"}]}
        }));
        shell_or_attach(terminal, app, runtime, Some("shell".into()), false).await?;
        app.synthetic_context = None;
    } else {
        app.error = Some("node shell pod did not reach Running".into());
    }
    let _ = client.delete(&pods_gvr, Some("default"), &pod_name).await;
    app.status = format!("node shell on {node_name} done, debug pod deleted");
    load(app, runtime).await;
    Ok(())
}

pub(crate) async fn config_mtime() -> Option<std::time::SystemTime> {
    let mut latest = None;
    for dir in crate::config::config_dirs()
        .into_iter()
        .chain(crate::config::data_dirs())
    {
        for file in [
            "config.yaml",
            "plugins.yaml",
            "hotkeys.yaml",
            "views.yaml",
            "keybindings.yaml",
            "fastforwards.yaml",
            "aliases.yaml",
        ] {
            if let Ok(meta) = tokio::fs::metadata(dir.join(file)).await
                && let Ok(modified) = meta.modified()
                && latest.is_none_or(|l| modified > l)
            {
                latest = Some(modified);
            }
        }
    }
    latest
}

pub(crate) async fn helm_release_for_row(
    app: &App,
    runtime: &Runtime,
) -> Option<(String, String, serde_json::Value)> {
    let row = app.selected_synthetic()?;
    let (ns, name) = (row.first()?.clone(), row.get(1)?.clone());
    let secrets = list_or_demo(runtime, "", "v1", "secrets", Some(&ns)).await;
    for secret in &secrets {
        if secret.get("type").and_then(|v| v.as_str()) != Some("helm.sh/release.v1") {
            continue;
        }
        if let Some(release) = secret
            .pointer("/data/release")
            .and_then(|v| v.as_str())
            .and_then(decode_helm_release)
            && release.get("name").and_then(|v| v.as_str()) == Some(&name)
        {
            return Some((ns, name, release));
        }
    }
    None
}

pub(crate) async fn helm_values(app: &mut App, runtime: &mut Runtime) {
    match helm_release_for_row(app, runtime).await {
        Some((ns, name, release)) => {
            let values = release
                .get("config")
                .cloned()
                .unwrap_or(serde_json::json!({}));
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
    match crate::kubectl::helm_rollback_release(&client, &ns, &name, 0, 300, false).await {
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
    for (resource, scope) in [("roles", Some(ns.as_str())), ("clusterroles", None)] {
        let roles = list_or_demo(
            runtime,
            "rbac.authorization.k8s.io",
            "v1",
            resource,
            scope.filter(|s| !s.is_empty()),
        )
        .await;
        for candidate in roles {
            if obj_name(&candidate) == role {
                body = crate::yaml::to_string(&candidate).unwrap_or_default();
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
        match tokio::process::Command::new(tool)
            .args(&args)
            .env_remove("KUBE_OXIDE_TOKEN")
            .output()
            .await
        {
            Ok(output) => {
                let body = format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
                app.show_text(format!("Scan {image} ({tool})"), &body);
                return;
            }
            Err(_) => continue,
        }
    }
    app.error = Some("image scan needs trivy or grype on PATH".into());
}
