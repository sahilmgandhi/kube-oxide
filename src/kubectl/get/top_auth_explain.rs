use super::*;

pub(crate) fn top_cpu(text: &str) -> String {
    // kubectl always millicores: 1001m, never unitless 1.0.
    format!("{}m", crate::util::parse_cpu_millis(text).round() as i64)
}

pub(crate) fn top_mem(text: &str) -> String {
    // kubectl top: consistent Mi.
    format!(
        "{}Mi",
        (crate::util::parse_memory_bytes(text) / 1048576.0).round() as i64
    )
}

pub(crate) async fn cmd_top(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Top(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    // top pods|nodes [NAME]: the optional NAME filters, it is
    // never silently ignored.
    let positional = positionals(&opts.rest);
    let what = positional.first().map(|s| s.as_str()).unwrap_or("pods");
    let name_filter = positional.get(1).cloned();
    let client = connect(opts).await?;
    let ns = if opts.all_namespaces {
        None
    } else {
        Some(opts.namespace.as_deref().unwrap_or("default"))
    };
    if let Some(r) = top_dispatch_a(opts, args, &client, ns, &name_filter, what).await {
        return r;
    }
    if let Some(r) = top_dispatch_b(opts, args, &client, ns, &name_filter, what).await {
        return r;
    }
    if let Some(r) = top_dispatch_c(opts, args, &client, ns, &name_filter, what).await {
        return r;
    }
    unreachable!("top_dispatch dispatch")
}

async fn top_dispatch_a(
    opts: &GlobalOpts,
    args: &super::super::typed::TopArgs,
    client: &KubeClient,
    ns: Option<&str>,
    name_filter: &Option<String>,
    what: &str,
) -> Option<Result<()>> {
    if !matches!(what, "pods" | "pod" | "po") {
        return None;
    }
    let result: Result<()> = async {
        match what {
            "pods" | "pod" | "po" => {
                if args.containers {
                    let rows: Vec<_> = client
                        .metrics_containers(ns)
                        .await
                        .into_iter()
                        .filter(|(_, pod, _, _, _)| {
                            name_filter.as_deref().is_none_or(|name| pod == name)
                        })
                        .collect();
                    if rows.is_empty() {
                        bail!("error: Metrics API not available");
                    }
                    let (headers, rows): (Vec<String>, Vec<Vec<String>>) = if opts.all_namespaces {
                        (
                            vec![
                                "NAMESPACE".into(),
                                "POD".into(),
                                "NAME".into(),
                                "CPU(cores)".into(),
                                "MEMORY(bytes)".into(),
                            ],
                            rows.into_iter()
                                .map(|(ns, pod, c, cpu, mem)| {
                                    vec![ns, pod, c, top_cpu(&cpu), top_mem(&mem)]
                                })
                                .collect(),
                        )
                    } else {
                        (
                            vec![
                                "POD".into(),
                                "NAME".into(),
                                "CPU(cores)".into(),
                                "MEMORY(bytes)".into(),
                            ],
                            rows.into_iter()
                                .map(|(_, pod, c, cpu, mem)| {
                                    vec![pod, c, top_cpu(&cpu), top_mem(&mem)]
                                })
                                .collect(),
                        )
                    };
                    print_table(&headers, &rows, opts.no_headers);
                    return Ok(());
                }
                let metrics = client.metrics("pods", ns).await;
                if metrics.is_empty() {
                    bail!("error: Metrics API not available");
                }
                let mut rows: Vec<Vec<String>> = metrics
                    .iter()
                    .filter(|(key, _)| {
                        let (_, name) = key.split_once('/').unwrap_or(("", key));
                        name_filter.as_deref().is_none_or(|want| name == want)
                    })
                    .map(|(key, (cpu, mem))| {
                        let (ns, name) = key.split_once('/').unwrap_or(("", key));
                        if opts.all_namespaces {
                            vec![ns.into(), name.into(), top_cpu(cpu), top_mem(mem)]
                        } else {
                            vec![name.into(), top_cpu(cpu), top_mem(mem)]
                        }
                    })
                    .collect();
                rows.sort();
                let headers: Vec<String> = if opts.all_namespaces {
                    vec![
                        "NAMESPACE".into(),
                        "NAME".into(),
                        "CPU(cores)".into(),
                        "MEMORY(bytes)".into(),
                    ]
                } else {
                    vec!["NAME".into(), "CPU(cores)".into(), "MEMORY(bytes)".into()]
                };
                print_table(&headers, &rows, opts.no_headers);
            }
            _ => unreachable!(),
        }
        Ok(())
    }
    .await;
    Some(result)
}

async fn top_dispatch_b(
    opts: &GlobalOpts,
    _args: &super::super::typed::TopArgs,
    client: &KubeClient,
    _ns: Option<&str>,
    name_filter: &Option<String>,
    what: &str,
) -> Option<Result<()>> {
    if !matches!(what, "nodes" | "node" | "no") {
        return None;
    }
    let result: Result<()> = async {
        match what {
            "nodes" | "node" | "no" => {
                let metrics = client.metrics("nodes", None).await;
                if metrics.is_empty() {
                    bail!("error: Metrics API not available");
                }
                let nodes = client
                    .list(&Gvr::new("", "v1", "nodes"), None)
                    .await
                    .unwrap_or_default();
                let quantity = |node: &Value, ptr: &str| -> String {
                    match node.pointer(ptr) {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Number(n)) => n.to_string(),
                        _ => "0".into(),
                    }
                };
                let mut rows: Vec<Vec<String>> = metrics
                    .iter()
                    .filter(|(name, _)| {
                        name_filter
                            .as_deref()
                            .is_none_or(|want| (*name).as_str() == want)
                    })
                    .map(|(name, (cpu, mem))| {
                        let node = nodes.iter().find(|n| obj_name(n) == name);
                        let pct = |used: f64, cap: f64| {
                            if cap > 0.0 {
                                format!("{}%", (used / cap * 100.0).round() as i64)
                            } else {
                                "<unknown>".into()
                            }
                        };
                        let (cpu_pct, mem_pct) = match node {
                            Some(node) => (
                                pct(
                                    crate::util::parse_cpu_millis(cpu),
                                    crate::util::parse_cpu_millis(&quantity(
                                        node,
                                        "/status/allocatable/cpu",
                                    )),
                                ),
                                pct(
                                    crate::util::parse_memory_bytes(mem),
                                    crate::util::parse_memory_bytes(&quantity(
                                        node,
                                        "/status/allocatable/memory",
                                    )),
                                ),
                            ),
                            None => ("<unknown>".into(), "<unknown>".into()),
                        };
                        vec![name.clone(), top_cpu(cpu), cpu_pct, top_mem(mem), mem_pct]
                    })
                    .collect();
                rows.sort();
                print_table(
                    &[
                        "NAME".into(),
                        "CPU(cores)".into(),
                        "CPU(%)".into(),
                        "MEMORY(bytes)".into(),
                        "MEMORY(%)".into(),
                    ],
                    &rows,
                    opts.no_headers,
                );
            }
            _ => unreachable!(),
        }
        Ok(())
    }
    .await;
    Some(result)
}

async fn top_dispatch_c(
    _opts: &GlobalOpts,
    _args: &super::super::typed::TopArgs,
    _client: &KubeClient,
    _ns: Option<&str>,
    _name_filter: &Option<String>,
    what: &str,
) -> Option<Result<()>> {
    let result: Result<()> =
        async { bail!("error: unknown resource type \"{what}\" for top (pods|nodes)") }.await;
    Some(result)
}

pub(crate) async fn cmd_auth(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let super::typed::TypedCommand::Auth(auth) = &opts.typed else {
        unreachable!("dispatch")
    };
    if let Some(r) = auth_dispatch_a(opts, &client, auth).await {
        return r;
    }
    if let Some(r) = auth_dispatch_b(opts, &client, auth).await {
        return r;
    }
    unreachable!("auth_dispatch dispatch")
}

async fn auth_dispatch_a(
    opts: &GlobalOpts,
    client: &KubeClient,
    auth: &super::typed::AuthCommand,
) -> Option<Result<()>> {
    if !matches!(auth.subcommand(), "can-i") {
        return None;
    }
    let result: Result<()> = async {
        match auth.subcommand() {
            "can-i"
                if matches!(auth, super::typed::AuthCommand::CanI(a) if a.list)
                    && positionals(&opts.rest).len() <= 1 =>
            {
                // Context namespace, not hardcoded default.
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
                let body = json!({
                    "apiVersion": "authorization.k8s.io/v1",
                    "kind": "SelfSubjectRulesReview",
                    "spec": {"namespace": ns}
                });
                let resp = client
                    .raw_request(
                        "POST",
                        "/apis/authorization.k8s.io/v1/selfsubjectrulesreviews",
                        Some(body),
                    )
                    .await?;
                let mut rows = vec![vec![
                    "Resources".into(),
                    "Non-Resource URLs".into(),
                    "Resource Names".into(),
                    "Verbs".into(),
                ]];
                let review = crate::types::SelfSubjectRulesReview::parse(&resp);
                let join = |v: &Option<Vec<&str>>| v.as_deref().unwrap_or(&[]).join(" ");
                for (rules, is_resource) in [
                    (review.status.resource_rules, true),
                    (review.status.non_resource_rules, false),
                ] {
                    if let Some(rules) = rules {
                        for rule in &rules {
                            rows.push(vec![
                                if is_resource {
                                    join(&rule.resources)
                                } else {
                                    String::new()
                                },
                                if is_resource {
                                    String::new()
                                } else {
                                    join(&rule.non_resource_urls)
                                },
                                join(&rule.resource_names),
                                join(&rule.verbs),
                            ]);
                        }
                    }
                }
                let (header, body) = rows.split_first().unwrap();
                print_table(header, body, false);
                Ok(())
            }
            "can-i" => {
                // kubectl auth can-i VERB RESOURCE [NAME]
                let verb = opts.rest.get(1).cloned().unwrap_or_default();
                let resource = opts.rest.get(2).cloned().unwrap_or_default();
                let name = opts.rest.get(3).cloned().unwrap_or_default();
                if verb.is_empty() || resource.is_empty() || opts.rest.len() > 4 {
                    bail!("error: usage: auth can-i VERB RESOURCE [NAME]");
                }
                let def = resolve_def(client, &resource).await?;
                let body = json!({
                    "apiVersion": "authorization.k8s.io/v1",
                    "kind": "SelfSubjectAccessReview",
                    "spec": {"resourceAttributes": {
                        "namespace": scope_ns(opts, client, &def).unwrap_or(""),
                        "verb": verb,
                        "group": def.gvr.group,
                        "resource": def.gvr.resource,
                        "name": name,
                    }}
                });
                let resp = client
                    .raw_request(
                        "POST",
                        "/apis/authorization.k8s.io/v1/selfsubjectaccessreviews",
                        Some(body),
                    )
                    .await?;
                let allowed = t::SelfSubjectAccessReview::parse(&resp)
                    .status
                    .allowed
                    .unwrap_or(false);
                println!("{}", if allowed { "yes" } else { "no" });
                if !allowed {
                    return Err(crate::util::ExitError(1).into());
                }
                Ok(())
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn auth_dispatch_b(
    _opts: &GlobalOpts,
    client: &KubeClient,
    auth: &super::typed::AuthCommand,
) -> Option<Result<()>> {
    if !matches!(auth.subcommand(), "whoami") {
        return None;
    }
    let result: Result<()> = async {
        match auth.subcommand() {
            "whoami" => {
                let body = json!({
                    "apiVersion": "authentication.k8s.io/v1",
                    "kind": "SelfSubjectReview"
                });
                let resp = client
                    .raw_request(
                        "POST",
                        "/apis/authentication.k8s.io/v1/selfsubjectreviews",
                        Some(body),
                    )
                    .await?;
                let review = t::SelfSubjectReview::parse(&resp);
                let user = &review.status.user_info;
                let mut rows = vec![
                    vec!["Username".into(), user.username.unwrap_or("").into()],
                    vec![
                        "Groups".into(),
                        format!(
                            "[{}]",
                            user.groups
                                .as_ref()
                                .map(|g| g.join(" "))
                                .unwrap_or_default()
                        ),
                    ],
                ];
                if let Some(extra) = &user.extra {
                    for (key, values) in extra {
                        rows.push(vec![
                            format!("Extra: {key}"),
                            format!("[{}]", values.join(" ")),
                        ]);
                    }
                }
                print_table(&["ATTRIBUTE".into(), "VALUE".into()], &rows, false);
                Ok(())
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

/// A dotted explain candidate (`widgets.example.com` of
/// `widgets.example.com.spec`) is real only when discovery
/// resolved it: `resolve_def` guesses a def for unknown
/// dotted names (kind = first segment, group = the rest),
/// which must not shadow the shorter real candidate.
pub(crate) fn explain_candidate_ok(def: &ResourceDef, parts: &[&str], take: usize) -> bool {
    if def.kind == parts[0] || def.gvr.resource != parts[0] {
        return false;
    }
    take == 1 || def.gvr.group == parts[1..take].join(".")
}

pub(crate) async fn cmd_explain(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let Some(target) = positional.first() else {
        bail!("error: You must specify the type of resource to explain.");
    };
    let super::typed::TypedCommand::Explain(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let recursive = args.recursive;
    let parts: Vec<&str> = target.split('.').collect();
    // Fully-qualified CRD: <plural>.<group>[.field...]; otherwise the
    // first segment is the resource and the rest is a field path.
    let (def, field_path): (ResourceDef, Vec<&str>) =
        if resolve(parts[0], &[]).is_some() || parts.len() == 1 {
            (resolve_def(&client, parts[0]).await?, parts[1..].to_vec())
        } else {
            let mut found = None;
            for take in (1..=parts.len()).rev() {
                if let Ok(def) = resolve_def(&client, &parts[..take].join(".")).await
                    && explain_candidate_ok(&def, &parts, take)
                {
                    found = Some((def, parts[take..].to_vec()));
                    break;
                }
            }
            match found {
                Some(pair) => pair,
                None => (resolve_def(&client, parts[0]).await?, parts[1..].to_vec()),
            }
        };
    let openapi = client.raw_request("GET", "/openapi/v2", None).await?;
    let definitions = openapi
        .get("definitions")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    // Find definition by kind + group.
    let mut current: Option<Value> = definitions
        .values()
        .find(|d| {
            t::OpenApiDefinition::parse(d)
                .group_version_kinds
                .map(|gvks| {
                    gvks.iter().any(|g| {
                        g.kind == Some(def.kind.as_str()) && g.group == Some(def.gvr.group.as_str())
                    })
                })
                .unwrap_or(false)
        })
        .cloned();
    let Some(schema) = current.take() else {
        bail!("error: couldn't find resource for \"{target}\"");
    };
    if !def.gvr.group.is_empty() {
        println!("GROUP:      {}", def.gvr.group);
    }
    println!("KIND:       {}", def.kind);
    println!("VERSION:    {}", def.gvr.version);
    // Walk field path through $ref/properties.
    let _resolve_ref = |schema: &Value, definitions: &serde_json::Map<String, Value>| -> Value {
        if let Some(r) = schema.get("$ref").and_then(|v| v.as_str()) {
            let key = r.trim_start_matches("#/definitions/");
            if let Some(def) = definitions.get(key) {
                return def.clone();
            }
        }
        schema.clone()
    };
    let resolved = explain_walk(schema, &definitions, &field_path)?;
    explain_props(&resolved, recursive, &definitions);
    Ok(())
}

fn explain_walk(
    mut schema: Value,
    definitions: &serde_json::Map<String, Value>,
    field_path: &[&str],
) -> Result<Value> {
    let resolve_ref = |schema: &Value, definitions: &serde_json::Map<String, Value>| -> Value {
        if let Some(r) = schema.get("$ref").and_then(|v| v.as_str()) {
            let key = r.trim_start_matches("#/definitions/");
            if let Some(def) = definitions.get(key) {
                return def.clone();
            }
        }
        schema.clone()
    };
    for field in field_path {
        let mut resolved = resolve_ref(&schema, definitions);
        // Traverse array items: pod.spec.containers.image
        if resolved.get("type").and_then(|v| v.as_str()) == Some("array")
            && let Some(items) = resolved.get("items").cloned()
        {
            resolved = resolve_ref(&items, definitions);
        }
        let prop = resolved
            .pointer(&format!("/properties/{field}"))
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("error: field \"{field}\" does not exist"))?;
        schema = prop;
    }
    let mut resolved = resolve_ref(&schema, definitions);
    if resolved.get("type").and_then(|v| v.as_str()) == Some("array")
        && let Some(items) = resolved.get("items").cloned()
    {
        // `explain pod.spec.containers` lists the item fields.
        let item_schema = resolve_ref(&items, definitions);
        if item_schema.get("properties").is_some() {
            resolved = item_schema;
        }
    }
    if let Some(last) = field_path.last() {
        let ty = resolved
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("object");
        println!("\nFIELD: {last} <{ty}>\n");
    }
    if let Some(desc) = resolved.get("description").and_then(|v| v.as_str()) {
        println!(
            "\nDESCRIPTION:\n    {}",
            crate::ui::clean_lines(desc).replace('\n', "\n    ")
        );
    }
    Ok(resolved)
}

fn explain_props(resolved: &Value, recursive: bool, definitions: &serde_json::Map<String, Value>) {
    let resolve_ref = |schema: &Value, definitions: &serde_json::Map<String, Value>| -> Value {
        if let Some(r) = schema.get("$ref").and_then(|v| v.as_str()) {
            let key = r.trim_start_matches("#/definitions/");
            if let Some(def) = definitions.get(key) {
                return def.clone();
            }
        }
        schema.clone()
    };
    if let Some(props) = resolved.get("properties").and_then(|v| v.as_object()) {
        println!("\nFIELDS:");
        let required: Vec<&str> = resolved
            .get("required")
            .and_then(|v| v.as_array())
            .map(|r| r.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        for (name, prop) in props {
            let prop = resolve_ref(prop, definitions);
            let ty = prop
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("object");
            let req = if required.contains(&name.as_str()) {
                " -required-"
            } else {
                ""
            };
            println!("  {name}\t<{ty}>{req}");
            if let Some(desc) = prop.get("description").and_then(|v| v.as_str()) {
                for line in desc.lines() {
                    println!("    {line}");
                }
                println!();
            }
            if recursive && let Some(sub) = prop.get("properties").and_then(|v| v.as_object()) {
                for (sub_name, sub_prop) in sub {
                    let sub_prop = resolve_ref(sub_prop, definitions);
                    let sub_ty = sub_prop
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("object");
                    println!("    {sub_name} <{sub_ty}>");
                }
            }
        }
    }
}
