use super::*;

/// `create ingress|role|clusterrole|rolebinding|
/// clusterrolebinding|quota|priorityclass|pdb` generators (#122).
pub(crate) async fn cmd_create_simple_generator(opts: &GlobalOpts, kind: &str) -> Result<()> {
    let super::typed::TypedCommand::Create(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let name = opts.rest.get(1).cloned().unwrap_or_default();
    if name.is_empty() {
        bail!("error: You must specify a name.");
    }
    let (resource, obj): (&str, Value) = match kind {
        "ingress" | "ing" => simple_ingress(args, &name)?,
        "role" | "clusterrole" => simple_role(kind, args, &name)?,
        "rolebinding" | "clusterrolebinding" => simple_binding(kind, opts, args, &name)?,
        "quota" | "resourcequota" => simple_quota(args, &name)?,
        "priorityclass" | "pc" => simple_priorityclass(args, &name)?,
        _ => simple_pdb(opts, args, &name)?,
    };
    // For bindings, --user named a subject, not the kubeconfig
    // user; do not connect as that identity.
    let mut connect_opts;
    let opts = if matches!(kind, "rolebinding" | "clusterrolebinding") {
        connect_opts = opts.clone();
        connect_opts.user = None;
        &connect_opts
    } else {
        opts
    };
    let client = connect_optional_client_dry(opts).await?;
    let def = resolve_def_optional(client.as_ref(), resource).await?;
    let ns = scope_ns_optional(opts, client.as_ref(), &def);
    let created =
        create_maybe_dry_optional(opts, client.as_ref(), &def, ns.as_deref(), obj).await?;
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
    Ok(())
}

fn split_csv_values(values: &[String]) -> Vec<String> {
    values
        .iter()
        .flat_map(|v| {
            v.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn simple_ingress(args: &super::typed::CreateArgs, name: &str) -> Result<(&'static str, Value)> {
    // --rule=host/path=svc:port[,tls][,tls=secret]
    let mut rules = Vec::new();
    let mut tls = Vec::new();
    for rule in &args.rule {
        let mut parts = rule.split(',');
        let main = parts.next().unwrap_or("");
        let (host_path, svc_port) = main
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("error: invalid --rule \"{rule}\""))?;
        let (host, path) = match host_path.split_once('/') {
            Some((h, p)) => (h.to_string(), format!("/{p}")),
            None => (host_path.to_string(), "/".to_string()),
        };
        let (svc, port) = svc_port
            .rsplit_once(':')
            .ok_or_else(|| anyhow::anyhow!("error: invalid --rule \"{rule}\""))?;
        let port_value = match port.parse::<i64>() {
            Ok(n) => json!({"number": n}),
            Err(_) => json!({"name": port}),
        };
        let mut rule_obj = json!({
            "http": {"paths": [{
                "path": path, "pathType": "ImplementationSpecific",
                "backend": {"service": {"name": svc, "port": port_value}}
            }]}
        });
        if !host.is_empty() && host != "*" {
            rule_obj["host"] = json!(host);
        }
        rules.push(rule_obj);
        for extra in parts {
            if extra == "tls" {
                tls.push(json!({"hosts": [host]}));
            } else if let Some(secret) = extra.strip_prefix("tls=") {
                tls.push(json!({"hosts": [host], "secretName": secret}));
            }
        }
    }
    let mut spec = json!({"rules": rules});
    if let Some(class) = &args.class {
        spec["ingressClassName"] = json!(class);
    }
    if !tls.is_empty() {
        spec["tls"] = json!(tls);
    }
    let mut obj = json!({
        "apiVersion": "networking.k8s.io/v1", "kind": "Ingress",
        "metadata": {"name": name}, "spec": spec
    });
    for ann in &args.annotation {
        if let Some((k, v)) = ann.split_once('=') {
            obj["metadata"]["annotations"][k] = json!(v);
        }
    }
    Ok(("ingresses", obj))
}

pub(crate) fn simple_role(
    kind: &str,
    args: &super::typed::CreateArgs,
    name: &str,
) -> Result<(&'static str, Value)> {
    let verbs = split_csv_values(&args.verb);
    let resources = split_csv_values(&args.resource);
    if verbs.is_empty() || resources.is_empty() {
        bail!("error: --verb and --resource are required");
    }
    // Upstream --resource form: resource[.group][/subresource]
    // (pods, pods/log, deployments.apps, deployments.apps/scale).
    // One PolicyRule per API group: merging groups into one rule
    // grants the Cartesian product of groups x resources.
    let mut rules: Vec<Value> = Vec::new();
    for r in &resources {
        let (base, subresource) = match r.split_once('/') {
            Some((base, sub)) => (base, Some(sub)),
            None => (r.as_str(), None),
        };
        let (resource, group) = match base.split_once('.') {
            Some((resource, group)) => (resource.to_string(), group.to_string()),
            None => (base.to_string(), String::new()),
        };
        let resource = match subresource {
            Some(sub) => format!("{resource}/{sub}"),
            None => resource,
        };
        if let Some(rule) = rules
            .iter_mut()
            .find(|rule| rule["apiGroups"][0].as_str() == Some(group.as_str()))
        {
            if !rule["resources"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(resource.as_str())))
            {
                rule["resources"]
                    .as_array_mut()
                    .expect("resources array")
                    .push(json!(resource));
            }
        } else {
            rules.push(json!({
                "apiGroups": [group], "resources": [resource], "verbs": verbs
            }));
        }
    }
    let mut rule = rules.remove(0);
    let names = split_csv_values(&args.resource_name);
    if !names.is_empty() {
        rule["resourceNames"] = json!(names);
        for extra in &mut rules {
            extra["resourceNames"] = json!(names);
        }
    }
    let mut all_rules = vec![rule];
    all_rules.extend(rules);
    let (api, kind_name, resource) = if kind == "role" {
        ("rbac.authorization.k8s.io/v1", "Role", "roles")
    } else {
        (
            "rbac.authorization.k8s.io/v1",
            "ClusterRole",
            "clusterroles",
        )
    };
    Ok((
        resource,
        json!({"apiVersion": api, "kind": kind_name,
               "metadata": {"name": name}, "rules": all_rules}),
    ))
}

fn simple_binding(
    kind: &str,
    opts: &GlobalOpts,
    args: &super::typed::CreateArgs,
    name: &str,
) -> Result<(&'static str, Value)> {
    let (role_kind, role_name) = match (&args.role, &args.clusterrole) {
        (Some(r), None) if kind == "rolebinding" => ("Role", r.clone()),
        (None, Some(r)) => ("ClusterRole", r.clone()),
        _ => bail!(
            "error: exactly one of --role/--clusterrole is required{}",
            if kind == "clusterrolebinding" {
                " (--clusterrole only)"
            } else {
                ""
            }
        ),
    };
    let mut subjects = Vec::new();
    // --user is the binding subject here (global kubeconfig
    // --user is shadowed, like kubectl); it is cleared
    // before connecting below.
    if let Some(user) = &opts.user {
        for u in split_csv_values(std::slice::from_ref(user)) {
            subjects.push(json!({"kind": "User", "name": u,
                "apiGroup": "rbac.authorization.k8s.io"}));
        }
    }
    for group in split_csv_values(&args.group) {
        subjects.push(json!({"kind": "Group", "name": group,
            "apiGroup": "rbac.authorization.k8s.io"}));
    }
    for sa in split_csv_values(&args.serviceaccount) {
        let (sa_ns, sa_name) = match sa.split_once(':') {
            Some((ns, n)) => (Some(ns.to_string()), n.to_string()),
            None => (opts.namespace.clone(), sa),
        };
        let mut subject = json!({"kind": "ServiceAccount", "name": sa_name});
        if let Some(ns) = sa_ns {
            subject["namespace"] = json!(ns);
        }
        subjects.push(subject);
    }
    if subjects.is_empty() {
        bail!("error: at least one subject (--user/--group/--serviceaccount) is required");
    }
    let (kind_name, resource) = if kind == "rolebinding" {
        ("RoleBinding", "rolebindings")
    } else {
        ("ClusterRoleBinding", "clusterrolebindings")
    };
    Ok((
        resource,
        json!({
            "apiVersion": "rbac.authorization.k8s.io/v1", "kind": kind_name,
            "metadata": {"name": name},
            "roleRef": {"apiGroup": "rbac.authorization.k8s.io",
                        "kind": role_kind, "name": role_name},
            "subjects": subjects
        }),
    ))
}

fn simple_quota(args: &super::typed::CreateArgs, name: &str) -> Result<(&'static str, Value)> {
    let mut hard = serde_json::Map::new();
    for pair in split_csv_values(&args.hard) {
        let (k, v) = pair
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("error: invalid --hard \"{pair}\""))?;
        hard.insert(k.to_string(), json!(v));
    }
    if hard.is_empty() {
        bail!("error: --hard is required");
    }
    Ok((
        "resourcequotas",
        json!({"apiVersion": "v1", "kind": "ResourceQuota",
               "metadata": {"name": name}, "spec": {"hard": hard}}),
    ))
}

fn simple_priorityclass(
    args: &super::typed::CreateArgs,
    name: &str,
) -> Result<(&'static str, Value)> {
    let value: i64 = args
        .value
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("error: --value is required"))?
        .parse()
        .map_err(|_| anyhow::anyhow!("error: invalid --value"))?;
    let mut obj = json!({
        "apiVersion": "scheduling.k8s.io/v1", "kind": "PriorityClass",
        "metadata": {"name": name}, "value": value,
        "globalDefault": args.global_default
    });
    if let Some(desc) = &args.description {
        obj["description"] = json!(desc);
    }
    if let Some(policy) = &args.preemption_policy {
        obj["preemptionPolicy"] = json!(policy);
    }
    Ok(("priorityclasses", obj))
}

fn simple_pdb(
    opts: &GlobalOpts,
    args: &super::typed::CreateArgs,
    name: &str,
) -> Result<(&'static str, Value)> {
    // pdb
    let selector = opts
        .selector
        .clone()
        .ok_or_else(|| anyhow::anyhow!("error: --selector is required"))?;
    let mut match_labels = serde_json::Map::new();
    for term in selector.split(',') {
        if let Some((k, v)) = term.trim().split_once('=') {
            match_labels.insert(k.trim().to_string(), json!(v.trim()));
        }
    }
    let mut spec = json!({"selector": {"matchLabels": match_labels}});
    let int_or_string = |v: &str| match v.parse::<i64>() {
        Ok(n) => json!(n),
        Err(_) => json!(v),
    };
    match (&args.min_available, &args.max_unavailable) {
        (Some(v), None) => spec["minAvailable"] = int_or_string(v),
        (None, Some(v)) => spec["maxUnavailable"] = int_or_string(v),
        _ => bail!("error: exactly one of --min-available/--max-unavailable is required"),
    }
    Ok((
        "poddisruptionbudgets",
        json!({"apiVersion": "policy/v1", "kind": "PodDisruptionBudget",
               "metadata": {"name": name}, "spec": spec}),
    ))
}
