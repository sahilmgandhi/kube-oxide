use super::*;

pub(crate) async fn cmd_expose(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Expose(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let port: i64 = match &args.port {
        Some(v) => crate::kubectl::kustomize::parse_port(v, "--port")?,
        None => bail!("error: --port is required"),
    };
    // A named targetPort stays a string; an invalid numeric one
    // errors instead of silently becoming --port.
    let target_port: Value = match &args.target_port {
        Some(v) if v.chars().all(|c| c.is_ascii_digit()) => {
            json!(crate::kubectl::kustomize::parse_port(v, "--target-port")?)
        }
        Some(v) if !v.is_empty() => json!(v),
        _ => json!(port),
    };
    let svc_type = args
        .service_type
        .clone()
        .unwrap_or_else(|| "ClusterIP".into());
    if !matches!(
        svc_type.as_str(),
        "ClusterIP" | "NodePort" | "LoadBalancer" | "ExternalName"
    ) {
        bail!("error: invalid --type value \"{svc_type}\"");
    }
    if let Some(protocol) = &args.protocol
        && !matches!(protocol.as_str(), "TCP" | "UDP" | "SCTP")
    {
        bail!("error: invalid --protocol value \"{protocol}\" (TCP|UDP|SCTP)");
    }
    if names.is_empty() || names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name to expose.");
    }
    for name in &names {
        let source = client.get(&def.gvr, ns.as_deref(), name).await?;
        let deployment = crate::types::Deployment::parse(&source);
        let template_labels = deployment
            .spec
            .template
            .as_ref()
            .and_then(|t| t.metadata.labels.as_ref());
        let selector_map = template_labels.or(deployment.metadata.labels.as_ref());
        let selector = match selector_map {
            Some(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| {
                        (
                            k.to_string(),
                            v.map(|v| Value::String(v.to_string()))
                                .unwrap_or(Value::Null),
                        )
                    })
                    .collect(),
            ),
            None => json!({}),
        };
        if selector.as_object().map(|m| m.is_empty()).unwrap_or(true) {
            bail!("error: couldn't find selector for {name}; refusing to expose all pods");
        }
        let svc_name = args.name.clone().unwrap_or_else(|| name.clone());
        let svc = json!({
            "apiVersion": "v1", "kind": "Service",
            "metadata": {"name": svc_name, "labels": {"run": name}},
            "spec": {"type": svc_type, "selector": selector,
                     "ports": [{"port": port, "targetPort": target_port,
                                "protocol": args.protocol.clone().unwrap_or_else(|| "TCP".into())}]}
        });
        let svc_def = resolve_def(&client, "services").await?;
        let created = create_maybe_dry(opts, &client, &svc_def, ns.as_deref(), svc).await?;
        result_line(&svc_def, &created, &dry_verb(opts, "exposed"), opts);
    }
    Ok(())
}

pub(crate) async fn cmd_run(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Run(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let positional = &args.args;
    let name = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let image = args
        .image
        .clone()
        .ok_or_else(|| anyhow::anyhow!("error: --image is required"))?;
    if name.is_empty() || image.is_empty() {
        bail!("error: You must specify a pod name and --image.");
    }
    let restart = args.restart.clone().unwrap_or_else(|| "Always".into());
    if !matches!(restart.as_str(), "Always" | "OnFailure" | "Never") {
        bail!("error: invalid --restart value \"{restart}\" (Always|OnFailure|Never)");
    }
    let run_port: Option<i64> = match &args.port {
        Some(v) => Some(crate::kubectl::kustomize::parse_port(v, "--port")?),
        None => None,
    };
    let command: Vec<String> = if !args.command_args.is_empty() {
        args.command_args.clone()
    } else {
        positional[1..].to_vec()
    };
    let pod = run_pod_manifest(args, &name, &image, &restart, run_port, &command)?;
    let client = connect_optional_client_dry(opts).await?;
    let def = resolve_def_optional(client.as_ref(), "pods").await?;
    let ns = scope_ns_optional(opts, client.as_ref(), &def);
    let created =
        create_maybe_dry_optional(opts, client.as_ref(), &def, ns.as_deref(), pod).await?;
    result_line(
        &def,
        &created,
        if opts.dry_run.is_some() {
            "created (dry run)"
        } else {
            "created"
        },
        opts,
    );
    if args.expose {
        run_expose_service(opts, client.as_ref(), &ns, &name, run_port).await?;
    }
    run_attach_or_rm(opts, args, client.as_ref(), &def, &ns, &name).await
}

fn run_pod_manifest(
    args: &super::typed::RunArgs,
    name: &str,
    image: &str,
    restart: &str,
    run_port: Option<i64>,
    command: &[String],
) -> Result<Value> {
    let mut container = json!({"name": name, "image": image});
    if !command.is_empty() {
        if args.command_only {
            container["command"] = json!(command);
        } else {
            container["args"] = json!(command);
        }
    }
    if let Some(port) = run_port {
        container["ports"] = json!([{"containerPort": port}]);
    }
    if args.stdin || args.tty {
        container["stdin"] = json!(true);
        container["stdinOnce"] = json!(true);
        container["tty"] = json!(args.tty);
    }
    if !args.env.is_empty() {
        let mut env = Vec::new();
        for pair in &args.env {
            for term in pair.split(',') {
                let (k, v) = term
                    .split_once('=')
                    .ok_or_else(|| anyhow::anyhow!("error: invalid --env \"{term}\""))?;
                env.push(json!({"name": k, "value": v}));
            }
        }
        container["env"] = json!(env);
    }
    let mut labels = json!({"run": name});
    if let Some(spec) = &args.labels {
        for term in spec.split(',') {
            if let Some((k, v)) = term.trim().split_once('=') {
                labels[k.trim()] = json!(v.trim());
            }
        }
    }
    let mut pod = json!({
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": name, "labels": labels},
        "spec": {"restartPolicy": restart, "containers": [container]}
    });
    if let Some(overrides) = &args.overrides {
        // --overrides is a JSON strategic-merge patch on the pod.
        let patch: Value = serde_json::from_str(overrides)
            .map_err(|e| anyhow::anyhow!("error: invalid --overrides JSON: {e}"))?;
        crate::kubectl::kustomize::strategic_merge(&mut pod, &patch);
    }
    Ok(pod)
}

async fn run_expose_service(
    opts: &GlobalOpts,
    client: Option<&KubeClient>,
    ns: &Option<String>,
    name: &str,
    run_port: Option<i64>,
) -> Result<()> {
    let svc_port = run_port.unwrap_or(80);
    let svc = json!({
        "apiVersion": "v1", "kind": "Service",
        "metadata": {"name": name, "labels": {"run": name}},
        "spec": {"selector": {"run": name},
                 "ports": [{"port": svc_port, "targetPort": svc_port}]}
    });
    let svc_def = resolve_def_optional(client, "services").await?;
    let created_svc = create_maybe_dry_optional(opts, client, &svc_def, ns.as_deref(), svc).await?;
    result_line(
        &svc_def,
        &created_svc,
        if opts.dry_run.is_some() {
            "created (dry run)"
        } else {
            "created"
        },
        opts,
    );
    Ok(())
}

async fn run_attach_or_rm(
    opts: &GlobalOpts,
    args: &super::typed::RunArgs,
    client: Option<&KubeClient>,
    def: &ResourceDef,
    ns: &Option<String>,
    name: &str,
) -> Result<()> {
    if opts.dry_run.is_none()
        && let Some(client) = client
    {
        let ns_name = ns.clone().unwrap_or_else(|| "default".into());
        if args.stdin || args.tty {
            // Attach like `kubectl run -it`, retrying while the
            // pod starts; --rm deletes afterwards.
            let mut last_err = None;
            let mut attached_ok = false;
            for _ in 0..120 {
                match client
                    .attach_with(&ns_name, name, Some(name), true, args.tty)
                    .await
                {
                    Ok(attached) => {
                        let code = run_attached(attached, true, args.tty).await?;
                        attached_ok = true;
                        if args.rm {
                            let _ = client.delete(&def.gvr, ns.as_deref(), name).await;
                            println!("pod \"{name}\" deleted");
                        }
                        if code != 0 {
                            return Err(crate::util::ExitError(code).into());
                        }
                        break;
                    }
                    Err(e) => {
                        last_err = Some(e);
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    }
                }
            }
            if !attached_ok && let Some(e) = last_err {
                return Err(e);
            }
        } else if args.rm {
            // --rm without attach: wait for a terminal phase,
            // then delete (kubectl run --rm semantics).
            loop {
                let obj = client.get(&def.gvr, ns.as_deref(), name).await?;
                let phase = obj
                    .pointer("/status/phase")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if matches!(phase, "Succeeded" | "Failed") {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            client.delete(&def.gvr, ns.as_deref(), name).await?;
            println!("pod \"{name}\" deleted");
        }
    }
    Ok(())
}

pub(crate) async fn cmd_autoscale(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Autoscale(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let (ty, names) = parse_type_names(&args.args);
    let parse_nonneg = |value: &Option<String>, flag: &str, default: Option<i64>| -> Result<i64> {
        match value {
            Some(v) => {
                let n: i64 = v
                    .parse()
                    .map_err(|_| anyhow::anyhow!("error: invalid {flag} value \"{v}\""))?;
                if n < 0 {
                    bail!("error: {flag} must be >= 0");
                }
                Ok(n)
            }
            None => default.ok_or_else(|| anyhow::anyhow!("error: {flag} is required")),
        }
    };
    let min = parse_nonneg(&args.min, "--min", Some(1))?;
    let max = parse_nonneg(&args.max, "--max", None)?;
    let cpu = parse_nonneg(&args.cpu_percent, "--cpu-percent", Some(80))?;
    if max == 0 || min > max {
        bail!("error: --max must be >= 1 and >= --min");
    }
    if names.is_empty() || names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name to autoscale.");
    }
    let client = connect_optional_client_dry(opts).await?;
    let def = resolve_def_optional(client.as_ref(), &ty).await?;
    let ns = scope_ns_optional(opts, client.as_ref(), &def);
    for name in &names {
        let hpa = json!({
            "apiVersion": "autoscaling/v2", "kind": "HorizontalPodAutoscaler",
            "metadata": {"name": args.name.clone().unwrap_or_else(|| name.clone())},
            "spec": {
                "scaleTargetRef": {"apiVersion": format!("{}/{}", def.gvr.group, def.gvr.version).trim_start_matches('/').to_string(),
                                   "kind": def.kind, "name": name},
                "minReplicas": min, "maxReplicas": max,
                "metrics": [{"type": "Resource", "resource": {"name": "cpu",
                    "target": {"type": "Utilization", "averageUtilization": cpu}}}]
            }
        });
        let hpa_def = resolve_def_optional(client.as_ref(), "hpa").await?;
        let created =
            create_maybe_dry_optional(opts, client.as_ref(), &hpa_def, ns.as_deref(), hpa).await?;
        result_line(&hpa_def, &created, &dry_verb(opts, "autoscaled"), opts);
    }
    Ok(())
}
