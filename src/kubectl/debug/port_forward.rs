use super::*;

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
    let mut service_ports: Vec<(
        Option<i64>,
        Option<String>,
        Option<crate::types::QuantityValue>,
    )> = Vec::new();
    if let Some((ty, name)) = target.split_once('/')
        && matches!(ty, "svc" | "service" | "services")
    {
        let ns = effective_namespace(opts, &client);
        let svc = client
            .get(&Gvr::new("", "v1", "services"), Some(ns), name)
            .await?;
        service_ports = crate::types::Service::parse(&svc)
            .spec
            .ports
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.port, p.name.map(String::from), p.target_port))
            .collect();
    }
    let (ns, pod) = resolve_pod(&client, opts, &target).await?;
    // Named pod ports, for targetPort names and local:name specs.
    let pod_obj = client
        .get(&Gvr::new("", "v1", "pods"), Some(&ns), &pod)
        .await
        .unwrap_or(json!({}));
    let pod_typed = crate::types::Pod::parse(&pod_obj);
    let named_port = |name: &str| -> Option<u16> {
        pod_typed.spec.containers.iter().flatten().find_map(|c| {
            c.ports.iter().flatten().find_map(|port| {
                if port.name == Some(name) {
                    port.container_port
                        .and_then(|p| u64::try_from(p).ok())
                        .and_then(valid_port)
                } else {
                    None
                }
            })
        })
    };
    let resolve_remote = |spec: &str| -> Result<u16> {
        if !service_ports.is_empty() {
            // Match by service port number or port name.
            for (port, name, target) in &service_ports {
                let svc_port = port.and_then(|p| u64::try_from(p).ok());
                if svc_port.map(|p| p.to_string()).as_deref() == Some(spec)
                    || name.as_deref() == Some(spec)
                {
                    return match target {
                        // No `as u16` truncation: a malformed
                        // targetPort 70000 must not forward to 4464.
                        Some(crate::types::QuantityValue::Other(Value::Number(n))) => n
                            .as_u64()
                            .and_then(valid_port)
                            .ok_or_else(|| anyhow::anyhow!("error: invalid targetPort")),
                        Some(crate::types::QuantityValue::Text(name)) => named_port(name)
                            .ok_or_else(|| {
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
    port_forward_run(opts, &client, ns, pod, forwards).await?;
    Ok(())
}

/// `--address` list (comma-separated IPs / localhost);
/// default both loopbacks, like kubectl (#144).
pub(crate) fn parse_forward_addresses(address: Option<&str>) -> Result<Vec<String>> {
    match address {
        None => Ok(vec!["127.0.0.1".into(), "::1".into()]),
        Some(list) => {
            let mut out = Vec::new();
            for addr in list.split(',').map(str::trim).filter(|a| !a.is_empty()) {
                if addr == "localhost" || addr.parse::<std::net::IpAddr>().is_ok() {
                    out.push(addr.to_string());
                } else {
                    bail!("error: invalid --address \"{addr}\"");
                }
            }
            if out.is_empty() {
                bail!("error: invalid --address \"{list}\"");
            }
            Ok(out)
        }
    }
}

async fn port_forward_run(
    opts: &GlobalOpts,
    client: &KubeClient,
    ns: String,
    pod: String,
    forwards: Vec<(u16, u16)>,
) -> Result<()> {
    let super::typed::TypedCommand::PortForward(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let addresses = parse_forward_addresses(args.address.as_deref())?;
    let explicit_address = args.address.is_some();
    // Validate each pod port stream up front (#144): RBAC /
    // 404 / refused must fail now, not silently per-connection.
    for (_, remote) in &forwards {
        let mut forwarder = client.portforward(&ns, &pod, *remote).await?;
        if forwarder.take_stream(*remote).is_none() {
            bail!("error: port-forward {ns}/{pod}:{remote}: no stream");
        }
        drop(forwarder);
    }
    // Bind all listeners up front; with the default dual
    // loopback, one family failing (no IPv6) warns and the
    // other still serves.
    let mut listeners = Vec::new();
    for (local, remote) in &forwards {
        let mut bound_any = false;
        for address in &addresses {
            match tokio::net::TcpListener::bind((address.as_str(), *local)).await {
                Ok(listener) => {
                    bound_any = true;
                    let bound = listener.local_addr()?.port();
                    let shown = if address.contains(':') {
                        format!("[{address}]")
                    } else {
                        address.clone()
                    };
                    println!("Forwarding from {shown}:{bound} -> {remote}");
                    listeners.push((listener, *remote));
                }
                Err(e) if !explicit_address => {
                    eprintln!("warning: cannot bind {address}:{local}: {e}");
                }
                Err(e) => return Err(e.into()),
            }
        }
        if !bound_any {
            bail!("error: cannot bind any address for local port {local}");
        }
    }
    let mut tasks = Vec::new();
    for (listener, remote) in listeners {
        let client = client.clone();
        let ns = ns.clone();
        let pod = pod.clone();
        tasks.push(tokio::spawn(async move {
            let mut accept_failures = 0u32;
            loop {
                let (mut socket, _) = match listener.accept().await {
                    Ok(accepted) => {
                        accept_failures = 0;
                        accepted
                    }
                    Err(e) => {
                        accept_failures += 1;
                        match accept_retry_backoff(&e, accept_failures) {
                            Some(backoff) => {
                                if accept_failures == 1 || accept_failures.is_power_of_two() {
                                    eprintln!("port-forward accept failed ({e}); retrying");
                                }
                                tokio::time::sleep(backoff).await;
                                continue;
                            }
                            None => return Err(e.into()),
                        }
                    }
                };
                let client = client.clone();
                let ns = ns.clone();
                let pod = pod.clone();
                tokio::spawn(async move {
                    // Report per-connection errors (#144)
                    // instead of silently dropping them.
                    match client.portforward(&ns, &pod, remote).await {
                        Ok(mut forwarder) => match forwarder.take_stream(remote) {
                            Some(mut stream) => {
                                if let Err(e) =
                                    tokio::io::copy_bidirectional(&mut socket, &mut stream).await
                                {
                                    eprintln!("port-forward {ns}/{pod}:{remote}: {e}");
                                }
                            }
                            None => {
                                eprintln!("port-forward {ns}/{pod}:{remote}: no stream");
                            }
                        },
                        Err(e) => {
                            eprintln!("port-forward {ns}/{pod}:{remote}: {e}");
                        }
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
