// SPDX-License-Identifier: Apache-2.0
//! kubectl::debug — split from the former monolithic kubectl.rs.

use super::*;

pub(crate) async fn resolve_pod(
    client: &KubeClient,
    opts: &GlobalOpts,
    target: &str,
) -> Result<(String, String)> {
    // pod name, or deploy/name, svc/name, job/name -> a pod behind it.
    let ns = opts
        .namespace
        .clone()
        .unwrap_or_else(|| client.default_namespace.clone());
    if let Some((ty, name)) = target.split_once('/') {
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
            names[0],
            names.join(", ")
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
            .unwrap_or(&client.default_namespace)
            .to_string();
        let pods = client.list(&Gvr::new("", "v1", "pods"), Some(&ns)).await?;
        let tail: u32 = args
            .tail
            .as_deref()
            .and_then(|v| v.parse().ok())
            .unwrap_or(u32::MAX);
        let all_containers = args.all_containers;
        let prefix = args.prefix;
        let container = &args.container;
        let previous = args.previous;
        let timestamps = args.timestamps;
        let since = args
            .since
            .as_deref()
            .and_then(|v| crate::client::parse_duration_secs(v).map(|s| s as u64));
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
                        println!("[pod/{name}/{c}] {line}");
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
    let tail: u32 = args
        .tail
        .as_deref()
        .and_then(|v| {
            if v == "-1" {
                Some(u32::MAX)
            } else {
                v.parse().ok()
            }
        })
        .unwrap_or(u32::MAX);
    let previous = args.previous;
    let follow = args.follow;
    let timestamps = args.timestamps;
    let since = args
        .since
        .as_deref()
        .and_then(|v| crate::client::parse_duration_secs(v).map(|s| s as u64));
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
                    println!("[pod/{pod}/{c}] {line}");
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
            eprintln!("{message}");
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
        let ns = opts
            .namespace
            .as_deref()
            .unwrap_or(&client.default_namespace);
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
                                    .map(|p| p as u16)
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
                        Some(Value::Number(n)) => Ok(n.as_u64().unwrap_or(0) as u16),
                        Some(Value::String(name)) => named_port(name).ok_or_else(|| {
                            anyhow::anyhow!("error: targetPort \"{name}\" not found on pod")
                        }),
                        _ => Ok(svc_port.unwrap_or(0) as u16),
                    };
                }
            }
            bail!("error: service does not have a port \"{spec}\"");
        }
        if let Ok(port) = spec.parse::<u16>() {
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
    let default_ns = opts
        .namespace
        .as_deref()
        .unwrap_or(&client.default_namespace);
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
        let extract = (|| -> Result<()> {
            let mut archive = tar::Archive::new(std::io::Cursor::new(&data));
            for entry in archive.entries()? {
                let mut entry = entry?;
                let path = entry.path()?.into_owned();
                if path.is_absolute()
                    || path
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    bail!("error: refusing unsafe tar member {}", path.display());
                }
                let kind = entry.header().entry_type();
                if !kind.is_file() && !kind.is_dir() {
                    bail!("error: refusing non-regular tar member {}", path.display());
                }
                entry.unpack_in(&tmp)?;
            }
            Ok(())
        })();
        extract?;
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
        if target.exists() {
            if target.is_dir() {
                std::fs::remove_dir_all(&target)?;
            } else {
                std::fs::remove_file(&target)?;
            }
        }
        std::fs::rename(&extracted, &target).or_else(|_| -> Result<()> {
            // Cross-filesystem fallback.
            if extracted.is_dir() {
                copy_dir(&extracted, &target)
            } else {
                std::fs::copy(&extracted, &target)?;
                Ok(())
            }
        })?;
        drop(tmp_guard);
        println!("copied {remote_path} to {dst}");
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
        let script = format!(
            "mkdir -p {dir} && tar xf - -C {dir}{rename}",
            dir = shell_quote(&remote_dir),
            rename = if dest_name != base {
                format!(
                    " && mv {}/{} {}/{}",
                    shell_quote(&remote_dir),
                    shell_quote(&base),
                    shell_quote(&remote_dir),
                    shell_quote(&dest_name)
                )
            } else {
                String::new()
            }
        );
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
        println!("copied {src} to {remote_path}");
    } else {
        bail!("error: one of source/destination must be pod:path");
    }
    Ok(())
}

pub(crate) fn copy_dir(src: &std::path::Path, dst: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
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
        // Node debug pod like kubectl debug node/X.
        let name = format!("node-debugger-{}-{:x}", node, now_unix() % 0xffffff);
        let pod = json!({
            "apiVersion": "v1", "kind": "Pod",
            "metadata": {"name": name, "namespace": "default"},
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
        let def = resolve_def(&client, "pods").await?;
        client.create(&def.gvr, Some("default"), pod).await?;
        println!("Creating debugging pod {name} with container debugger on node {node}.");
        println!("Attach with: kubectl-oxide attach {name} -n default -it");
        println!("Delete when done: kubectl-oxide delete pod {name} -n default");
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

pub(crate) async fn cmd_proxy(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Proxy(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let port: u16 = args
        .port
        .as_deref()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8001);
    let address = args.address.clone().unwrap_or_else(|| "127.0.0.1".into());
    if address != "127.0.0.1" && address != "localhost" && address != "::1" {
        eprintln!(
            "WARNING: proxy on {address} exposes cluster credentials to the network without authentication"
        );
    }
    let listener = tokio::net::TcpListener::bind((address.as_str(), port)).await?;
    println!("Starting to serve on {address}:{port}");
    loop {
        let (mut socket, _) = listener.accept().await?;
        let client = client.clone();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            // Read the whole request: headers, then Content-Length
            // body bytes. A single 16 KiB read truncated large or
            // split-across-packets requests (#66). Cap at 10 MiB.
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
                    .unwrap_or(0)
                    .min(10 * 1024 * 1024);
                while raw.len() < header_end + content_length {
                    match socket.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => raw.extend_from_slice(&chunk[..n]),
                    }
                }
                raw.truncate(header_end + content_length);
            }
            let request = String::from_utf8_lossy(&raw).to_string();
            // DNS-rebinding guard: only localhost Host headers, like
            // kubectl's default --accept-hosts.
            let header_block = request.split("\r\n\r\n").next().unwrap_or("");
            let hosts: Vec<String> = header_block
                .lines()
                .filter_map(|line| {
                    let lower = line.to_lowercase();
                    lower
                        .strip_prefix("host:")
                        .map(|host| host.trim().to_string())
                })
                .collect();
            let host_ok = hosts.len() == 1 && {
                let host = hosts[0].trim();
                let host = if let Some(rest) = host.strip_prefix('[') {
                    rest.split(']').next().unwrap_or("")
                } else {
                    host.split(':').next().unwrap_or("")
                };
                matches!(host, "127.0.0.1" | "localhost" | "::1")
            };
            let csrf = header_block.lines().any(|line| {
                let lower = line.to_lowercase();
                lower.starts_with("origin:")
                    || (lower.starts_with("sec-fetch-site:")
                        && !lower.contains("same-origin")
                        && !lower.contains("none"))
            });
            if csrf {
                let payload = "{\"error\": \"forbidden origin\"}";
                let response = format!(
                    "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                let _ = socket.write_all(response.as_bytes()).await;
                return;
            }
            if !host_ok {
                let payload = "{\"error\": \"forbidden host\"}";
                let response = format!(
                    "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                let _ = socket.write_all(response.as_bytes()).await;
                return;
            }
            let mut parts = request.split_whitespace();
            let method = parts.next().unwrap_or("GET").to_string();
            let path = parts.next().unwrap_or("/").to_string();
            if !path.starts_with('/') || path.starts_with("//") {
                let payload = "{\"error\": \"bad path\"}";
                let response = format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                let _ = socket.write_all(response.as_bytes()).await;
                return;
            }
            let body = request
                .split_once("\r\n\r\n")
                .map(|(_, b)| b.to_string())
                .unwrap_or_default();
            let body_json = if body.is_empty() {
                None
            } else {
                serde_json::from_str(&body).ok()
            };
            match client.raw_request(&method, &path, body_json).await {
                Ok(value) => {
                    let payload = serde_json::to_string(&value).unwrap_or_default();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                }
                Err(e) => {
                    let payload = serde_json::json!({"error": format!("{e}")}).to_string();
                    let response = format!(
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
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
    fn container_names() {
        let pod = serde_json::json!({"spec":{"containers":[{"name":"a"},{"name":"b"},{}]}});
        assert_eq!(pod_container_names(&pod), ["a", "b"]);
        assert!(pod_container_names(&serde_json::json!({})).is_empty());
    }
}
