// SPDX-License-Identifier: Apache-2.0
//! kubectl::debug — split from the former monolithic kubectl.rs.

use super::*;

pub(crate) async fn resolve_pod(
    client: &KubeClient,
    opts: &GlobalOpts,
    target: &str,
) -> Result<(String, String)> {
    // pod name, or deploy/name, svc/name, job/name -> a pod behind it.
    if target.is_empty() {
        bail!("error: You must specify a pod name.");
    }
    let ns = opts
        .namespace
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if client.default_namespace.is_empty() {
                "default".into()
            } else {
                client.default_namespace.clone()
            }
        });
    if let Some((ty, name)) = target.split_once('/') {
        if ty.is_empty() || name.is_empty() {
            bail!("error: You must specify a pod name.");
        }
        let def = resolve_def(client, ty).await?;
        if def.gvr.resource == "pods" {
            return Ok((ns, name.to_string()));
        }
        let obj = client.get(&def.gvr, Some(&ns), name).await?;
        let selector = obj
            .pointer("/spec/selector/matchLabels")
            .or_else(|| obj.pointer("/spec/selector"))
            .cloned()
            .unwrap_or(json!({}));
        let sel = selector
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        let pods = client
            .list_field_selector(&Gvr::new("", "v1", "pods"), Some(&ns), "")
            .await
            .unwrap_or_default();
        if sel.is_empty() {
            bail!("error: {target} has no selector; specify a pod directly");
        }
        let pod = pods
            .iter()
            .find(|p| {
                let labels = p.pointer("/metadata/labels").cloned().unwrap_or(json!({}));
                selector_matches(&sel, &labels)
                    && p.pointer("/metadata/deletionTimestamp").is_none()
                    && p.pointer("/status/phase").and_then(|v| v.as_str()) == Some("Running")
            })
            .ok_or_else(|| anyhow::anyhow!("error: no pods found for {target}"))?;
        return Ok((ns, obj_name(pod).to_string()));
    }
    Ok((ns, target.to_string()))
}

pub(crate) async fn default_container(
    client: &KubeClient,
    ns: &str,
    pod: &str,
    container: Option<String>,
) -> Result<Option<String>> {
    if container.is_some() {
        return Ok(container);
    }
    let pod_obj = client
        .get(&Gvr::new("", "v1", "pods"), Some(ns), pod)
        .await?;
    // kubectl honors the default-container annotation, else first container.
    if let Some(name) = pod_obj
        .pointer("/metadata/annotations/kubectl.kubernetes.io~1default-container")
        .and_then(|v| v.as_str())
    {
        return Ok(Some(name.to_string()));
    }
    let names: Vec<String> = pod_obj
        .pointer("/spec/containers")
        .and_then(|v| v.as_array())
        .map(|cs| {
            cs.iter()
                .filter_map(|c| c.get("name").and_then(|n| n.as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if names.len() > 1 {
        eprintln!(
            "Defaulted container \"{}\" out of: {}",
            crate::ui::clean_text(&names[0]),
            crate::ui::clean_text(&names.join(", "))
        );
    }
    Ok(names.into_iter().next())
}

pub(crate) fn pod_container_names(pod: &Value) -> Vec<String> {
    pod.pointer("/spec/containers")
        .and_then(|v| v.as_array())
        .map(|cs| {
            cs.iter()
                .filter_map(|c| c.get("name").and_then(|n| n.as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// `--tail`/`--since` validation: invalid values error instead of
/// silently meaning "all logs" / "no since filter".
pub(crate) fn parse_logs_tail(tail: Option<&str>) -> Result<u32> {
    match tail {
        None | Some("-1") => Ok(u32::MAX),
        Some(v) => v
            .parse::<u32>()
            .map_err(|_| anyhow::anyhow!("error: invalid --tail value \"{v}\"")),
    }
}

pub(crate) fn parse_logs_since(since: Option<&str>) -> Result<Option<u64>> {
    match since {
        None => Ok(None),
        Some(v) => crate::client::parse_duration_secs(v)
            .map(|s| Some(s as u64))
            .ok_or_else(|| anyhow::anyhow!("error: invalid --since value \"{v}\"")),
    }
}

pub(crate) async fn cmd_logs(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Logs(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let _positional = &args.args;
    if let Some(selector) = &opts.selector {
        // kubectl logs -l app=web [--all-containers] [--prefix]
        let ns = opts
            .namespace
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if client.default_namespace.is_empty() {
                    "default"
                } else {
                    &client.default_namespace
                }
            })
            .to_string();
        let pods = client.list(&Gvr::new("", "v1", "pods"), Some(&ns)).await?;
        let tail: u32 = parse_logs_tail(args.tail.as_deref())?;
        let all_containers = args.all_containers;
        let prefix = args.prefix;
        let container = &args.container;
        let previous = args.previous;
        let timestamps = args.timestamps;
        let since = parse_logs_since(args.since.as_deref())?;
        for pod in pods {
            let labels = pod
                .pointer("/metadata/labels")
                .cloned()
                .unwrap_or(json!({}));
            if !selector_matches(selector, &labels) {
                continue;
            }
            let name = obj_name(&pod).to_string();
            let containers = if all_containers {
                pod_container_names(&pod)
            } else if let Some(c) = &container {
                vec![c.clone()]
            } else {
                pod_container_names(&pod).into_iter().take(1).collect()
            };
            for c in containers {
                let text = client
                    .pod_logs_ts(&ns, &name, Some(&c), tail, previous, since, timestamps)
                    .await
                    .unwrap_or_default();
                for line in text.lines() {
                    if prefix {
                        println!(
                            "[pod/{}/{}] {line}",
                            crate::ui::clean_text(&name),
                            crate::ui::clean_text(&c)
                        );
                    } else {
                        println!("{line}");
                    }
                }
            }
        }
        return Ok(());
    }
    let target = args
        .pod
        .clone()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let (ns, pod) = resolve_pod(&client, opts, &target).await?;
    let container = args.container.clone();
    let tail: u32 = parse_logs_tail(args.tail.as_deref())?;
    let previous = args.previous;
    let follow = args.follow;
    let timestamps = args.timestamps;
    let since = parse_logs_since(args.since.as_deref())?;
    let all_containers = args.all_containers;
    let prefix = args.prefix;
    if all_containers {
        let pod_obj = client
            .get(&Gvr::new("", "v1", "pods"), Some(&ns), &pod)
            .await?;
        let containers: Vec<String> = pod_obj
            .pointer("/spec/containers")
            .and_then(|v| v.as_array())
            .map(|cs| {
                cs.iter()
                    .filter_map(|c| {
                        c.get("name")
                            .and_then(|n| n.as_str())
                            .map(|s| s.to_string())
                    })
                    .collect()
            })
            .unwrap_or_default();
        for c in containers {
            let text = client
                .pod_logs_ts(&ns, &pod, Some(&c), tail, previous, since, timestamps)
                .await?;
            for line in text.lines() {
                if prefix {
                    println!(
                        "[pod/{}/{}] {line}",
                        crate::ui::clean_text(&pod),
                        crate::ui::clean_text(&c)
                    );
                } else {
                    println!("{line}");
                }
            }
        }
        return Ok(());
    }
    if follow {
        let container = default_container(&client, &ns, &pod, container.clone()).await?;
        use futures::StreamExt;
        use futures::io::AsyncBufReadExt;
        let stream = client
            .pod_logs_stream(&ns, &pod, container.as_deref(), tail, timestamps, since)
            .await?;
        let mut lines = stream.lines();
        while let Some(Ok(line)) = lines.next().await {
            println!("{line}");
        }
        return Ok(());
    }
    let container = default_container(&client, &ns, &pod, container).await?;
    let text = client
        .pod_logs_ts(
            &ns,
            &pod,
            container.as_deref(),
            tail,
            previous,
            since,
            timestamps,
        )
        .await?;
    print!("{text}");
    if !text.ends_with('\n') && !text.is_empty() {
        println!();
    }
    Ok(())
}

pub(crate) fn status_exit_code(
    status: &k8s_openapi::apimachinery::pkg::apis::meta::v1::Status,
) -> Option<i32> {
    status.details.as_ref().and_then(|d| {
        d.causes.as_ref().and_then(|causes| {
            causes
                .iter()
                .find(|c| c.reason.as_deref() == Some("ExitCode"))
                .and_then(|c| c.message.as_deref())
                .and_then(|m| m.parse::<i32>().ok())
        })
    })
}

pub(crate) async fn run_attached(
    mut attached: kube::api::AttachedProcess,
    stdin_enabled: bool,
    tty: bool,
) -> Result<i32> {
    // A TTY session needs the local terminal in raw mode, or the
    // local line discipline echoes input, buffers it until Enter,
    // and Ctrl-C kills kubectl instead of reaching the container.
    struct RawGuard(bool);
    impl Drop for RawGuard {
        fn drop(&mut self) {
            if self.0 {
                let _ = crossterm::terminal::disable_raw_mode();
            }
        }
    }
    let _raw = RawGuard(
        tty && std::io::IsTerminal::is_terminal(&std::io::stdin())
            && crossterm::terminal::enable_raw_mode().is_ok(),
    );
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stdin = attached.stdin();
    let mut stdout = attached.stdout();
    let mut stderr = attached.stderr();
    let status = attached.take_status();
    let mut resize = attached.terminal_size();
    let resize_task = tokio::spawn(async move {
        use futures::SinkExt;
        let mut tracker = crate::client::ResizeTracker::default();
        loop {
            if let Ok((w, h)) = crossterm::terminal::size()
                && let Some((width, height)) = tracker.next(w, h)
                && let Some(tx) = resize.as_mut()
            {
                let _ = tx.send(kube::api::TerminalSize { width, height }).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    });
    let stdin_task = tokio::spawn(async move {
        if !stdin_enabled {
            if let Some(mut s) = stdin {
                let _ = s.shutdown().await;
            }
            return;
        }
        let mut input = tokio::io::stdin();
        let mut buf = [0u8; 4096];
        loop {
            match input.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Some(s) = stdin.as_mut() {
                        let _ = s.write_all(&buf[..n]).await;
                        let _ = s.flush().await;
                    }
                }
            }
        }
        if let Some(mut s) = stdin {
            // Dropping does not close stdin in kube-rs; shutdown signals EOF.
            let _ = s.shutdown().await;
        }
    });
    let stdout_task = tokio::spawn(async move {
        if let Some(mut out) = stdout.take() {
            let mut buf = [0u8; 8192];
            let mut sink = tokio::io::stdout();
            loop {
                match out.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let _ = sink.write_all(&buf[..n]).await;
                        let _ = sink.flush().await;
                    }
                }
            }
        }
    });
    let stderr_task = tokio::spawn(async move {
        if let Some(mut err) = stderr.take() {
            let mut buf = [0u8; 8192];
            let mut sink = tokio::io::stderr();
            loop {
                match err.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let _ = sink.write_all(&buf[..n]).await;
                        let _ = sink.flush().await;
                    }
                }
            }
        }
    });
    let _ = stdout_task.await;
    let _ = stderr_task.await;
    stdin_task.abort();
    resize_task.abort();
    if let Some(status) = status
        && let Some(status) = status.await
        && status.status.as_deref() == Some("Failure")
    {
        if let Some(code) = status_exit_code(&status) {
            eprintln!("command terminated with exit code {code}");
            return Ok(code);
        }
        if let Some(message) = &status.message
            && !message.is_empty()
        {
            eprintln!("{}", crate::ui::clean_lines(message));
        }
        return Ok(1);
    }
    Ok(0)
}

pub(crate) async fn cmd_exec(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Exec(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let positional = &args.args;
    let target = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let (ns, pod) = resolve_pod(&client, opts, &target).await?;
    let container = args.container.clone();
    let tty = args.tty;
    let command: Vec<String> = if !args.command_args.is_empty() {
        args.command_args.clone()
    } else {
        positional[1..].to_vec()
    };
    if command.is_empty() {
        bail!("error: You must specify a command to execute. Use \"--\" to separate.");
    }
    let container = default_container(&client, &ns, &pod, container).await?;
    let attached = client
        .exec_command(&ns, &pod, container.as_deref(), &command, tty)
        .await?;
    let stdin_enabled = tty || args.stdin;
    let code = run_attached(attached, stdin_enabled, tty).await?;
    if code != 0 {
        return Err(crate::util::ExitError(code).into());
    }
    Ok(())
}

pub(crate) async fn cmd_attach(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Attach(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let positional = &args.args;
    let target = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let (ns, pod) = resolve_pod(&client, opts, &target).await?;
    let container = args.container.clone();
    let container = default_container(&client, &ns, &pod, container).await?;
    let attached = client.attach(&ns, &pod, container.as_deref()).await?;
    let code = run_attached(attached, true, true).await?;
    if code != 0 {
        return Err(crate::util::ExitError(code).into());
    }
    Ok(())
}

/// A cluster-supplied port number, validated instead of
/// truncated with `as u16`.
pub(crate) fn valid_port(port: u64) -> Option<u16> {
    u16::try_from(port).ok().filter(|p| *p != 0)
}

pub(crate) async fn cmd_port_forward(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::PortForward(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let positional = &args.args;
    let target = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a resource to forward to."))?;
    // For a Service, the requested port is the service port; resolve
    // targetPort (numeric or named) before forwarding to the pod.
    let mut service_ports: Vec<Value> = Vec::new();
    if let Some((ty, name)) = target.split_once('/')
        && matches!(ty, "svc" | "service" | "services")
    {
        let ns = effective_namespace(opts, &client);
        let svc = client
            .get(&Gvr::new("", "v1", "services"), Some(ns), name)
            .await?;
        service_ports = svc
            .pointer("/spec/ports")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
    }
    let (ns, pod) = resolve_pod(&client, opts, &target).await?;
    // Named pod ports, for targetPort names and local:name specs.
    let pod_obj = client
        .get(&Gvr::new("", "v1", "pods"), Some(&ns), &pod)
        .await
        .unwrap_or(json!({}));
    let named_port = |name: &str| -> Option<u16> {
        pod_obj
            .pointer("/spec/containers")
            .and_then(|v| v.as_array())
            .and_then(|cs| {
                cs.iter().find_map(|c| {
                    c.get("ports").and_then(|v| v.as_array()).and_then(|ports| {
                        ports.iter().find_map(|port| {
                            if port.get("name").and_then(|v| v.as_str()) == Some(name) {
                                port.get("containerPort")
                                    .and_then(|v| v.as_u64())
                                    .and_then(valid_port)
                            } else {
                                None
                            }
                        })
                    })
                })
            })
    };
    let resolve_remote = |spec: &str| -> Result<u16> {
        if !service_ports.is_empty() {
            // Match by service port number or port name.
            for port in &service_ports {
                let svc_port = port.get("port").and_then(|v| v.as_u64());
                let svc_name = port.get("name").and_then(|v| v.as_str());
                if svc_port.map(|p| p.to_string()).as_deref() == Some(spec)
                    || svc_name == Some(spec)
                {
                    return match port.get("targetPort") {
                        // No `as u16` truncation: a malformed
                        // targetPort 70000 must not forward to 4464.
                        Some(Value::Number(n)) => n
                            .as_u64()
                            .and_then(valid_port)
                            .ok_or_else(|| anyhow::anyhow!("error: invalid targetPort")),
                        Some(Value::String(name)) => named_port(name).ok_or_else(|| {
                            anyhow::anyhow!(
                                "error: targetPort \"{}\" not found on pod",
                                crate::ui::clean_text(name)
                            )
                        }),
                        _ => svc_port
                            .and_then(valid_port)
                            .ok_or_else(|| anyhow::anyhow!("error: invalid service port")),
                    };
                }
            }
            bail!("error: service does not have a port \"{spec}\"");
        }
        if let Ok(port) = spec.parse::<u16>()
            && port != 0
        {
            return Ok(port);
        }
        named_port(spec).ok_or_else(|| anyhow::anyhow!("error: port \"{spec}\" not found on pod"))
    };
    let mut forwards: Vec<(u16, u16)> = Vec::new();
    for spec in &positional[1..] {
        match spec.split_once(':') {
            // ":8080" and "0:8080": ephemeral local port.
            Some(("", remote)) => forwards.push((0, resolve_remote(remote)?)),
            Some((local, remote)) => forwards.push((local.parse()?, resolve_remote(remote)?)),
            None => {
                let remote = resolve_remote(spec)?;
                let local = spec.parse::<u16>().unwrap_or(remote);
                forwards.push((local, remote));
            }
        }
    }
    if forwards.is_empty() {
        bail!("error: You must specify at least one port to forward.");
    }
    let mut tasks = Vec::new();
    for (local, remote) in forwards {
        let client = client.clone();
        let ns = ns.clone();
        let pod = pod.clone();
        tasks.push(tokio::spawn(async move {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", local)).await?;
            let bound = listener.local_addr()?.port();
            println!("Forwarding from 127.0.0.1:{bound} -> {remote}");
            loop {
                let (mut socket, _) = listener.accept().await?;
                let client = client.clone();
                let ns = ns.clone();
                let pod = pod.clone();
                tokio::spawn(async move {
                    if let Ok(mut forwarder) = client.portforward(&ns, &pod, remote).await
                        && let Some(mut stream) = forwarder.take_stream(remote)
                    {
                        let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                    }
                });
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        }));
    }
    for task in tasks {
        task.await??;
    }
    Ok(())
}

/// Run exec, feeding stdin bytes, collecting stdout/stderr/status.
/// Returns (stdout, exit_code, stderr).
pub(crate) async fn exec_collect(
    client: &KubeClient,
    ns: &str,
    pod: &str,
    container: Option<&str>,
    command: &[String],
    input: Vec<u8>,
) -> Result<(Vec<u8>, i32, String)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut attached = client
        .exec_command(ns, pod, container, command, false)
        .await?;
    let status = attached.take_status();
    let mut stdin = attached.stdin();
    let mut stdout = attached.stdout();
    let mut stderr = attached.stderr();
    let write_task = tokio::spawn(async move {
        if let Some(mut s) = stdin.take() {
            let _ = s.write_all(&input).await;
            let _ = s.flush().await;
            // Dropping does not close stdin in kube-rs; shutdown is EOF.
            let _ = s.shutdown().await;
        }
    });
    let out_task = tokio::spawn(async move {
        let mut data = Vec::new();
        if let Some(mut out) = stdout.take() {
            let _ = out.read_to_end(&mut data).await;
        }
        data
    });
    let err_task = tokio::spawn(async move {
        let mut data = Vec::new();
        if let Some(mut err) = stderr.take() {
            let _ = err.read_to_end(&mut data).await;
        }
        data
    });
    let data = out_task.await.unwrap_or_default();
    let err = err_task.await.unwrap_or_default();
    let _ = write_task.await;
    let mut code = 0;
    if let Some(status) = status
        && let Some(status) = status.await
        && status.status.as_deref() == Some("Failure")
    {
        code = status_exit_code(&status).unwrap_or(1);
    }
    Ok((data, code, String::from_utf8_lossy(&err).to_string()))
}

pub(crate) fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Parse a `pod:path` / `ns/pod:path` cp operand. A local path
/// with a colon only counts as remote if the part before ':' has
/// no '.' or '/' beyond ns/pod (so ./a:b and file.txt:x stay
/// local-ish; kubectl uses the same heuristic).
pub(crate) fn parse_cp_remote(s: &str, default_ns: &str) -> Option<(String, String, String)> {
    let (left, path) = s.split_once(':')?;
    if left.is_empty() || left.starts_with('.') || left.starts_with('/') {
        return None;
    }
    match left.split_once('/') {
        Some((ns, pod)) if !pod.contains('/') && !ns.is_empty() && !pod.is_empty() => {
            Some((ns.into(), pod.into(), path.into()))
        }
        Some(_) => None,
        None => Some((default_ns.into(), left.into(), path.into())),
    }
}

/// Remote directory + final name for an upload: `pod:/` and
/// `pod:/tmp/` keep the local basename inside that directory;
/// `pod:/tmp/name` renames to `name`. Empty/dot destinations are
/// errors, not a silent `mv` into the parent.
pub(crate) fn cp_upload_target(remote_path: &str, base: &str) -> Result<(String, String)> {
    if remote_path.is_empty() {
        bail!("error: invalid remote path {remote_path}");
    }
    if remote_path.ends_with('/') {
        let dir = remote_path.trim_end_matches('/');
        return Ok((
            if dir.is_empty() {
                "/".into()
            } else {
                dir.into()
            },
            base.into(),
        ));
    }
    let dest_name = remote_path.rsplit('/').next().unwrap_or("");
    if dest_name.is_empty() || dest_name == "." || dest_name == ".." {
        bail!("error: invalid remote path {remote_path}");
    }
    let dir = match remote_path.rsplit_once('/') {
        Some((p, _)) if !p.is_empty() => p.to_string(),
        Some(_) => "/".to_string(),
        None => ".".to_string(),
    };
    Ok((dir, dest_name.to_string()))
}

pub(crate) async fn cmd_cp(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Cp(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let positional = &args.args;
    if positional.len() != 2 {
        bail!("error: You must specify source and destination.");
    }
    let container = args.container.clone();
    let (src, dst) = (&positional[0], &positional[1]);
    let default_ns = effective_namespace(opts, &client);
    let src_remote = parse_cp_remote(src, default_ns);
    let dst_remote = parse_cp_remote(dst, default_ns);
    if src_remote.is_some() && dst_remote.is_some() {
        bail!("error: one of source/destination must be a local path");
    }
    if let Some((ns, pod, remote_path)) = src_remote {
        // Download: tar the basename from its parent so members are
        // relative (real-remote.txt, rdir/sub/f.txt), like kubectl.
        let container = default_container(&client, &ns, &pod, container.clone()).await?;
        let trimmed = remote_path.trim_end_matches('/');
        let (parent, base) = match trimmed.rsplit_once('/') {
            Some((p, b)) if !b.is_empty() => (
                if p.is_empty() {
                    "/".to_string()
                } else {
                    p.to_string()
                },
                b.to_string(),
            ),
            _ => (".".to_string(), trimmed.to_string()),
        };
        // `cp pod:.. local` would escape the extraction dir via
        // tmp.join(".."); a leading-dash base is a tar flag (#65).
        if base == ".." || base == "." || base.is_empty() {
            bail!("error: invalid remote path {remote_path}");
        }
        let command = vec![
            "tar".into(),
            "cf".into(),
            "-".into(),
            "-C".into(),
            parent,
            "--".into(),
            base.clone(),
        ];
        let (data, code, err) = exec_collect(
            &client,
            &ns,
            &pod,
            container.as_deref(),
            &command,
            Vec::new(),
        )
        .await?;
        if code != 0 || data.is_empty() {
            bail!(
                "error: {}",
                if err.trim().is_empty() {
                    format!("tar: {remote_path}: not found in container")
                } else {
                    err.trim().to_string()
                }
            );
        }
        // Extract to a temp dir, validating members, then move into place.
        let tmp_guard = crate::fsutil::private_temp_dir("kube-oxide-cp")?;
        let tmp = tmp_guard.path().to_path_buf();
        extract_cp_tar(&data, &tmp, &base)?;
        let extracted = tmp.join(&base);
        if !extracted.exists() {
            bail!("error: {remote_path} not found in container");
        }
        let dst_path = std::path::Path::new(dst);
        let target = if dst_path.is_dir() || dst.ends_with('/') {
            std::fs::create_dir_all(dst_path)?;
            dst_path.join(&base)
        } else {
            if let Some(parent) = dst_path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
            dst_path.to_path_buf()
        };
        place_cp_download(&extracted, &target)?;
        drop(tmp_guard);
        println!(
            "copied {} to {}",
            crate::ui::clean_text(&remote_path),
            crate::ui::clean_text(dst)
        );
    } else if let Some((ns, pod, remote_path)) = dst_remote {
        // Upload: tar basename from local parent, extract into remote
        // parent (or into remote_path itself if it ends with '/').
        let container = default_container(&client, &ns, &pod, container.clone()).await?;
        let src_path = std::path::Path::new(src);
        if !src_path.exists() {
            bail!("error: {src}: no such file or directory");
        }
        let base = src_path
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("error: invalid source path {src}"))?
            .to_string_lossy()
            .to_string();
        let parent = src_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| ".".into());
        let tar_bytes = {
            let mut buf = Vec::new();
            {
                let mut builder = tar::Builder::new(&mut buf);
                builder.follow_symlinks(false);
                let full = std::path::Path::new(&parent).join(&base);
                if full.is_dir() {
                    builder.append_dir_all(&base, &full)?;
                } else {
                    builder.append_path_with_name(&full, &base)?;
                }
                builder.finish()?;
            }
            buf
        };
        let (remote_dir, dest_name) = cp_upload_target(&remote_path, &base)?;
        let script = cp_upload_script(&remote_dir, &base, &dest_name);
        let command = vec!["sh".into(), "-c".into(), script];
        let (_, code, err) = exec_collect(
            &client,
            &ns,
            &pod,
            container.as_deref(),
            &command,
            tar_bytes,
        )
        .await?;
        if code != 0 {
            bail!(
                "error: {}",
                if err.trim().is_empty() {
                    "remote tar extract failed".to_string()
                } else {
                    err.trim().to_string()
                }
            );
        }
        println!(
            "copied {} to {}",
            crate::ui::clean_text(src),
            crate::ui::clean_text(&remote_path)
        );
    } else {
        bail!("error: one of source/destination must be pod:path");
    }
    Ok(())
}

pub(crate) fn copy_dir(src: &std::path::Path, dst: &std::path::Path) -> Result<()> {
    // Never follow symlinks on either side: a symlink in the
    // extracted tree or at the destination must not redirect the
    // copy outside the target directory.
    if let Ok(meta) = std::fs::symlink_metadata(dst) {
        if meta.file_type().is_symlink() {
            std::fs::remove_file(dst)?;
        } else if !meta.is_dir() {
            bail!("error: {} exists and is not a directory", dst.display());
        }
    }
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            bail!("error: refusing to copy symlink {}", entry.path().display());
        } else if file_type.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            if let Ok(meta) = std::fs::symlink_metadata(&target) {
                if meta.file_type().is_symlink() {
                    std::fs::remove_file(&target)?;
                } else if meta.is_dir() {
                    bail!("error: {} exists and is a directory", target.display());
                }
            }
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Extract a `kubectl cp` download tarball into `tmp`. Every
/// member must live under `base` (the requested remote basename),
/// be a regular file or directory (no symlinks/hardlinks/devices/
/// sparse files), and loses suid/sgid/sticky + group/world-write
/// bits from the pod-supplied mode.
pub(crate) fn extract_cp_tar(data: &[u8], tmp: &std::path::Path, base: &str) -> Result<()> {
    let mut archive = tar::Archive::new(std::io::Cursor::new(data));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let mut components = path
            .components()
            .filter(|c| !matches!(c, std::path::Component::CurDir));
        let first_ok = matches!(
            components.next(),
            Some(std::path::Component::Normal(name)) if name == base
        );
        if path.is_absolute()
            || !first_ok
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            bail!(
                "error: refusing unsafe tar member {}",
                crate::ui::clean_text(&path.display().to_string())
            );
        }
        // Regular file ('0'/NUL) and directory ('5') only; sparse
        // files could expand far beyond the archive size.
        if !matches!(entry.header().entry_type().as_byte(), b'0' | 0 | b'5') {
            bail!(
                "error: refusing non-regular tar member {}",
                crate::ui::clean_text(&path.display().to_string())
            );
        }
        entry.set_mask(0o7022);
        entry.unpack_in(tmp)?;
    }
    Ok(())
}

/// Move an extracted download into place without ever recursively
/// deleting an existing destination tree: a type mismatch is an
/// error, directory-over-directory merges (tar semantics), and a
/// destination symlink is replaced, never followed.
pub(crate) fn place_cp_download(
    extracted: &std::path::Path,
    target: &std::path::Path,
) -> Result<()> {
    let extracted_is_dir = extracted.is_dir();
    if let Ok(meta) = std::fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            std::fs::remove_file(target)?;
        } else if meta.is_dir() && extracted_is_dir {
            return copy_dir(extracted, target);
        } else if meta.is_dir() != extracted_is_dir {
            bail!(
                "error: {} exists and is a {}",
                target.display(),
                if meta.is_dir() { "directory" } else { "file" }
            );
        } else {
            std::fs::remove_file(target)?;
        }
    }
    std::fs::rename(extracted, target).or_else(|_| -> Result<()> {
        // Cross-filesystem fallback.
        if extracted_is_dir {
            copy_dir(extracted, target)
        } else {
            std::fs::copy(extracted, target)?;
            Ok(())
        }
    })
}

/// Remote upload script. `--` guards mkdir/mv against a remote
/// directory or name starting with `-` (shell quoting alone does
/// not stop option parsing by the invoked program).
pub(crate) fn cp_upload_script(remote_dir: &str, base: &str, dest_name: &str) -> String {
    format!(
        "mkdir -p -- {dir} && tar xf - -C {dir}{rename}",
        dir = shell_quote(remote_dir),
        rename = if dest_name != base {
            format!(
                " && mv -- {}/{} {}/{}",
                shell_quote(remote_dir),
                shell_quote(base),
                shell_quote(remote_dir),
                shell_quote(dest_name)
            )
        } else {
            String::new()
        }
    )
}

pub(crate) async fn cmd_debug(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Debug(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let positional = &args.args;
    let target = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod or node."))?;
    let image = args.image.clone().unwrap_or_else(|| "busybox:1.37".into());
    let command: Vec<String> = if !args.command_args.is_empty() {
        args.command_args.clone()
    } else {
        positional[1..].to_vec()
    };
    let command = if command.is_empty() {
        vec!["sh".into()]
    } else {
        command
    };
    if let Some(node) = target.strip_prefix("node/") {
        if node.is_empty() {
            // An empty nodeName would let the scheduler place this
            // privileged host pod on any node.
            bail!("error: You must specify a node name.");
        }
        // Node debug pod like kubectl debug node/X, in the
        // -n/context namespace (not hardcoded default).
        let def = resolve_def(&client, "pods").await?;
        let ns = scope_ns(opts, &client, &def)
            .unwrap_or("default")
            .to_string();
        let name = format!("node-debugger-{}-{:x}", node, now_unix() % 0xffffff);
        let pod = json!({
            "apiVersion": "v1", "kind": "Pod",
            "metadata": {"name": name, "namespace": ns},
            "spec": {
                "hostNetwork": true, "hostPID": true, "hostIPC": true,
                "nodeName": node, "restartPolicy": "Never",
                "tolerations": [{"operator": "Exists"}],
                "containers": [{"name": "debugger", "image": image,
                    "command": command, "stdin": true, "tty": true,
                    "securityContext": {"privileged": true},
                    "volumeMounts": [{"name": "host-root", "mountPath": "/host"}]}],
                "volumes": [{"name": "host-root", "hostPath": {"path": "/"}}]
            }
        });
        client.create(&def.gvr, Some(&ns), pod).await?;
        println!("Creating debugging pod {name} with container debugger on node {node}.");
        println!("Attach with: kubectl-oxide attach {name} -n {ns} -it");
        println!("Delete when done: kubectl-oxide delete pod {name} -n {ns}");
        return Ok(());
    }
    // Ephemeral container on a pod.
    let (ns, pod_name) = resolve_pod(&client, opts, &target).await?;
    let patch = json!({"spec": {"ephemeralContainers": [{
        "name": format!("debugger-{}", now_unix() % 100000),
        "image": image, "command": command, "stdin": true, "tty": true
    }]}});
    let path = format!(
        "/api/v1/namespaces/{}/pods/{}/ephemeralcontainers",
        crate::resource::encode_segment(&ns),
        crate::resource::encode_segment(&pod_name)
    );
    client
        .patch_typed(
            &path,
            "application/strategic-merge-patch+json",
            serde_json::to_vec(&patch)?,
        )
        .await?;
    println!(
        "Targeting container \"debugger\". If you don't see a command prompt, try pressing enter."
    );
    Ok(())
}

/// Parse and authorize one `kubectl proxy` request. Returns
/// (method, path, JSON body) or (status, error). The proxy holds
/// cluster credentials, so: localhost Host only (DNS rebinding),
/// no Origin / cross-site fetch metadata (CSRF), allowlisted
/// methods, path-absolute API paths only, no chunked/duplicate-
/// Content-Length smuggling shapes, and a non-JSON body is
/// rejected instead of being silently dropped before forwarding
/// an empty mutation upstream.
pub(crate) fn parse_proxy_request(
    request: &str,
) -> std::result::Result<(String, String, Option<Value>), (u16, &'static str)> {
    let (header_block, body) = match request.split_once("\r\n\r\n") {
        Some((h, b)) => (h, b),
        None => (request, ""),
    };
    let mut lines = header_block.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    if !matches!(method, "GET" | "POST" | "PUT" | "PATCH" | "DELETE") {
        return Err((405, "method not allowed"));
    }
    if crate::client::validate_api_path(path).is_err() {
        return Err((400, "bad path"));
    }
    let mut hosts: Vec<String> = Vec::new();
    let mut content_lengths = 0usize;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err((400, "bad header"));
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim().to_ascii_lowercase();
        match name.as_str() {
            "host" => hosts.push(value),
            "origin" => return Err((403, "forbidden origin")),
            "sec-fetch-site" if !matches!(value.as_str(), "same-origin" | "none") => {
                return Err((403, "forbidden origin"));
            }
            "transfer-encoding" => return Err((400, "transfer-encoding not supported")),
            "content-length" => {
                content_lengths += 1;
                if content_lengths > 1
                    || value
                        .parse::<usize>()
                        .map(|n| n > 10 * 1024 * 1024)
                        .unwrap_or(true)
                {
                    return Err((400, "bad content-length"));
                }
            }
            _ => {}
        }
    }
    let host_ok = hosts.len() == 1 && {
        let host = hosts[0].trim();
        let host = if let Some(rest) = host.strip_prefix('[') {
            rest.split(']').next().unwrap_or("")
        } else {
            host.split(':').next().unwrap_or("")
        };
        matches!(host, "127.0.0.1" | "localhost" | "::1")
    };
    if !host_ok {
        return Err((403, "forbidden host"));
    }
    let body_json = if body.is_empty() {
        None
    } else {
        Some(serde_json::from_str(body).map_err(|_| (400, "body must be JSON"))?)
    };
    Ok((method.to_string(), path.to_string(), body_json))
}

pub(crate) async fn cmd_proxy(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Proxy(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let port: u16 = match &args.port {
        Some(v) => v
            .parse()
            .map_err(|_| anyhow::anyhow!("error: invalid --port value \"{v}\""))?,
        None => 8001,
    };
    let address = args.address.clone().unwrap_or_else(|| "127.0.0.1".into());
    if address != "127.0.0.1" && address != "localhost" && address != "::1" {
        eprintln!(
            "WARNING: proxy on {} exposes cluster credentials to the network without authentication",
            crate::ui::clean_text(&address)
        );
    }
    let listener = tokio::net::TcpListener::bind((address.as_str(), port)).await?;
    println!(
        "Starting to serve on {}:{port}",
        crate::ui::clean_text(&address)
    );
    loop {
        let (mut socket, _) = listener.accept().await?;
        let client = client.clone();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            // Read the whole request: headers, then Content-Length
            // body bytes. A single 16 KiB read truncated large or
            // split-across-packets requests (#66). Header cap
            // 1 MiB, body cap 10 MiB, and a read deadline so a
            // slow-loris client cannot pin a task forever.
            let read_request = async {
                let mut raw: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 16384];
                let header_end = loop {
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break Some(pos + 4);
                    }
                    if raw.len() > 1024 * 1024 {
                        break None;
                    }
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => break None,
                        Ok(n) => raw.extend_from_slice(&chunk[..n]),
                    }
                };
                if let Some(header_end) = header_end {
                    let headers = String::from_utf8_lossy(&raw[..header_end]).to_lowercase();
                    let content_length: usize = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse().ok())
                        .filter(|n| *n <= 10 * 1024 * 1024)
                        .unwrap_or(0);
                    while raw.len() < header_end + content_length {
                        match socket.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => raw.extend_from_slice(&chunk[..n]),
                        }
                    }
                    raw.truncate(header_end + content_length);
                }
                raw
            };
            let raw = match tokio::time::timeout(std::time::Duration::from_secs(30), read_request)
                .await
            {
                Ok(raw) => raw,
                Err(_) => return,
            };
            let request = String::from_utf8_lossy(&raw).to_string();
            let respond = |status: u16, payload: String| {
                let reason = match status {
                    200 => "OK",
                    400 => "Bad Request",
                    403 => "Forbidden",
                    405 => "Method Not Allowed",
                    _ => "Internal Server Error",
                };
                format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    payload.len(),
                    payload
                )
            };
            let (method, path, body_json) = match parse_proxy_request(&request) {
                Ok(parsed) => parsed,
                Err((status, error)) => {
                    let payload = serde_json::json!({"error": error}).to_string();
                    let _ = socket.write_all(respond(status, payload).as_bytes()).await;
                    return;
                }
            };
            match client.raw_request(&method, &path, body_json).await {
                Ok(value) => {
                    let payload = serde_json::to_string(&value).unwrap_or_default();
                    let _ = socket.write_all(respond(200, payload).as_bytes()).await;
                }
                Err(e) => {
                    let payload = serde_json::json!({"error": format!("{e}")}).to_string();
                    let _ = socket.write_all(respond(500, payload).as_bytes()).await;
                }
            }
        });
    }
}

// ---- cluster / config commands ----

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cp_remote_and_upload_target() {
        assert_eq!(
            parse_cp_remote("web:/tmp/a", "prod"),
            Some(("prod".into(), "web".into(), "/tmp/a".into()))
        );
        assert_eq!(
            parse_cp_remote("ns1/web:/tmp/a", "prod"),
            Some(("ns1".into(), "web".into(), "/tmp/a".into()))
        );
        assert_eq!(parse_cp_remote("./a:b", "prod"), None);
        assert_eq!(parse_cp_remote("/tmp/a:b", "prod"), None);
        assert_eq!(parse_cp_remote("a/b/c:/tmp", "prod"), None);
        // `cp file pod:/` lands at /file, not mkdir -p ''.
        assert_eq!(
            cp_upload_target("/", "file").unwrap(),
            ("/".into(), "file".into())
        );
        assert_eq!(
            cp_upload_target("/tmp/", "file").unwrap(),
            ("/tmp".into(), "file".into())
        );
        assert_eq!(
            cp_upload_target("/tmp/name", "file").unwrap(),
            ("/tmp".into(), "name".into())
        );
        assert_eq!(
            cp_upload_target("name", "file").unwrap(),
            (".".into(), "name".into())
        );
        assert!(cp_upload_target("", "file").is_err());
        assert!(cp_upload_target("/tmp/..", "file").is_err());
        assert!(cp_upload_target("/tmp/.", "file").is_err());
    }

    #[test]
    fn port_and_proxy_guards() {
        assert_eq!(valid_port(8080), Some(8080));
        assert_eq!(valid_port(0), None);
        assert_eq!(valid_port(70_000), None);
        let ok = "GET /api/v1/pods HTTP/1.1\r\nHost: 127.0.0.1:8001\r\n\r\n";
        assert!(parse_proxy_request(ok).is_ok());
        for bad in [
            // DNS rebinding / CSRF shapes.
            "GET /api/v1/pods HTTP/1.1\r\nHost: evil.example\r\n\r\n",
            "POST /api/v1/pods HTTP/1.1\r\nHost: localhost\r\nOrigin: https://evil.example\r\nContent-Length: 2\r\n\r\n{}",
            "GET /api/v1/pods HTTP/1.1\r\nHost: localhost\r\nSec-Fetch-Site: cross-site\r\n\r\n",
            // SSRF / method / smuggling shapes.
            "GET //evil.example/api HTTP/1.1\r\nHost: localhost\r\n\r\n",
            "CONNECT evil.example:443 HTTP/1.1\r\nHost: localhost\r\n\r\n",
            "POST /api/v1/pods HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
            "POST /api/v1/pods HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}",
            // Non-JSON body must not be dropped and forwarded empty.
            "POST /api/v1/pods HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\n\r\nnope",
        ] {
            assert!(parse_proxy_request(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn cp_upload_script_option_guards() {
        let script = cp_upload_script("-weird", "base", "-dest");
        assert!(script.contains("mkdir -p -- '-weird'"), "{script}");
        assert!(
            script.contains("mv -- '-weird'/'base' '-weird'/'-dest'"),
            "{script}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn cp_tar_extraction_and_placement() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "kube-oxide-cp-test-{}-{}",
            std::process::id(),
            crate::resource::now_unix()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let make_tar = |name: &str, mode: u32, kind: tar::EntryType, data: &[u8]| {
            // Assemble the archive by hand: the builder refuses
            // `..` paths, but a hostile pod's tar can contain them.
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(mode);
            header.set_entry_type(kind);
            header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
            header.set_cksum();
            let mut buf = header.as_bytes().to_vec();
            buf.extend_from_slice(data);
            buf.resize(buf.len().div_ceil(512) * 512, 0);
            buf.resize(buf.len() + 1024, 0);
            buf
        };
        // World-writable + suid bits from the pod are stripped,
        // owner execute is kept.
        let tar = make_tar("file", 0o7777, tar::EntryType::Regular, b"hi");
        extract_cp_tar(&tar, &dir, "file").unwrap();
        let mode = std::fs::metadata(dir.join("file"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7022, 0, "mode {mode:o}");
        assert_ne!(mode & 0o100, 0, "mode {mode:o}");
        // Members outside the requested basename, traversal, and
        // symlinks are refused.
        for (name, kind) in [
            ("other", tar::EntryType::Regular),
            ("file/../escape", tar::EntryType::Regular),
            ("file", tar::EntryType::Symlink),
        ] {
            let tar = make_tar(name, 0o644, kind, b"x");
            assert!(extract_cp_tar(&tar, &dir, "file").is_err(), "{name}");
        }
        // Placement: file-over-directory errors instead of
        // recursively deleting the directory; dir-over-dir merges.
        let extracted_file = dir.join("file");
        let target_dir = dir.join("target");
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::write(target_dir.join("keep"), "keep").unwrap();
        assert!(place_cp_download(&extracted_file, &target_dir).is_err());
        assert!(target_dir.join("keep").exists());
        let extracted_dir = dir.join("srcdir");
        std::fs::create_dir_all(&extracted_dir).unwrap();
        std::fs::write(extracted_dir.join("new"), "new").unwrap();
        place_cp_download(&extracted_dir, &target_dir).unwrap();
        assert!(target_dir.join("keep").exists());
        assert!(target_dir.join("new").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn logs_tail_since_validation() {
        assert_eq!(parse_logs_tail(None).unwrap(), u32::MAX);
        assert_eq!(parse_logs_tail(Some("-1")).unwrap(), u32::MAX);
        assert_eq!(parse_logs_tail(Some("10")).unwrap(), 10);
        assert!(parse_logs_tail(Some("banana")).is_err());
        assert!(parse_logs_tail(Some("-2")).is_err());
        assert_eq!(parse_logs_since(Some("5m")).unwrap(), Some(300));
        assert!(parse_logs_since(Some("banana")).is_err());
    }

    #[test]
    fn container_names() {
        let pod = serde_json::json!({"spec":{"containers":[{"name":"a"},{"name":"b"},{}]}});
        assert_eq!(pod_container_names(&pod), ["a", "b"]);
        assert!(pod_container_names(&serde_json::json!({})).is_empty());
    }
}
