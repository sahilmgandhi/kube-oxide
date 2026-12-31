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
    // Context namespace, not hardcoded "default" (#120).
    let ns_owned;
    let ns = if opts.all_namespaces {
        None
    } else {
        ns_owned = opts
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
        Some(ns_owned.as_str())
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
                        .metrics_containers_result(ns)
                        .await?
                        .into_iter()
                        .filter(|(_, pod, _, _, _)| {
                            name_filter.as_deref().is_none_or(|name| pod == name)
                        })
                        .collect();
                    if rows.is_empty() && name_filter.is_some() {
                        bail!(
                            "error: pod \"{}\" not found",
                            name_filter.as_deref().unwrap_or("")
                        );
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
                let metrics = client.metrics_result("pods", ns).await?;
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
                if rows.is_empty() && name_filter.is_some() {
                    bail!(
                        "error: pod \"{}\" not found",
                        name_filter.as_deref().unwrap_or("")
                    );
                }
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
                let metrics = client.metrics_result("nodes", None).await?;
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
                if rows.is_empty() && name_filter.is_some() {
                    bail!(
                        "error: node \"{}\" not found",
                        name_filter.as_deref().unwrap_or("")
                    );
                }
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
    if auth.subcommand() == "reconcile" {
        return cmd_auth_reconcile(opts, &client).await;
    }
    if let Some(r) = auth_dispatch_a(opts, &client, auth).await {
        return r;
    }
    if let Some(r) = auth_dispatch_b(opts, &client, auth).await {
        return r;
    }
    unreachable!("auth_dispatch dispatch")
}

/// Additive union for `auth reconcile` (#143): upstream keeps
/// existing extra rules/subjects unless --remove-extra-* is set.
/// Desired entries win on exact duplicates; extras are appended.
pub(crate) fn reconcile_desired(
    existing: &Value,
    desired: &Value,
    remove_extra_permissions: bool,
    remove_extra_subjects: bool,
) -> Value {
    let mut out = desired.clone();
    for (field, remove) in [
        ("rules", remove_extra_permissions),
        ("subjects", remove_extra_subjects),
    ] {
        if remove {
            continue;
        }
        let mut merged: Vec<Value> = out
            .get(field)
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if let Some(extra) = existing.get(field).and_then(|v| v.as_array()) {
            for entry in extra {
                if !merged.contains(entry) {
                    merged.push(entry.clone());
                }
            }
        }
        if !merged.is_empty() || out.get(field).is_some() {
            out[field] = Value::Array(merged);
        }
    }
    out
}

/// `auth reconcile -f FILE`: ensure RBAC objects from the file
/// exist, creating or updating. Additive by default (#143):
/// extra live rules/subjects survive unless --remove-extra-*;
/// --dry-run=client never mutates, =server sends dryRun=All.
pub(crate) async fn cmd_auth_reconcile(opts: &GlobalOpts, client: &KubeClient) -> Result<()> {
    let (remove_permissions, remove_subjects) = match &opts.typed {
        super::typed::TypedCommand::Auth(super::typed::AuthCommand::Reconcile(a)) => {
            (a.remove_extra_permissions, a.remove_extra_subjects)
        }
        _ => (false, false),
    };
    let client_dry = super::write::is_client_dry(opts);
    let server_dry = super::write::is_server_dry(opts);
    let manifests = load_manifests_async(opts).await?;
    if manifests.is_empty() {
        bail!("error: no objects passed to auth reconcile");
    }
    for obj in &manifests {
        let kind = obj.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        if !matches!(
            kind,
            "Role" | "ClusterRole" | "RoleBinding" | "ClusterRoleBinding"
        ) {
            bail!("error: auth reconcile only handles RBAC objects, got {kind}");
        }
        let def = def_for_object(client, obj).await?;
        let ns = object_ns(opts, client, &def, obj);
        let name = obj_name(obj).to_string();
        if name.is_empty() {
            bail!("error: {kind} object has no metadata.name");
        }
        let verb = |v: &str| {
            if opts.dry_run.is_some() {
                format!("{v} (dry run)")
            } else {
                v.to_string()
            }
        };
        let print_line = |v: &str| {
            println!(
                "{}/{} {}",
                crate::ui::clean_text(&def.kind.to_lowercase()),
                crate::ui::clean_text(&name),
                verb(v)
            );
        };
        match client.get(&def.gvr, ns.as_deref(), &name).await {
            Ok(existing) => {
                let role_ref_changed =
                    obj.get("roleRef") != existing.get("roleRef") && obj.get("roleRef").is_some();
                let mut desired =
                    reconcile_desired(&existing, obj, remove_permissions, remove_subjects);
                if let Some(ns) = &ns {
                    desired["metadata"]["namespace"] = Value::String(ns.clone());
                }
                if client_dry {
                    print_line("reconciled");
                    continue;
                }
                if role_ref_changed {
                    // roleRef is immutable: delete + recreate.
                    // Server dry-run can only validate the delete;
                    // the create would conflict with the live
                    // object, so it is not sent.
                    let mut path = def.gvr.object_path(ns.as_deref(), &name);
                    if server_dry {
                        path = format!("{path}?dryRun=All");
                    }
                    client
                        .raw_request(
                            "DELETE",
                            &path,
                            Some(json!({"kind": "DeleteOptions", "apiVersion": "v1"})),
                        )
                        .await?;
                    if server_dry {
                        print_line("reconciled");
                        continue;
                    }
                    for _ in 0..60 {
                        if client.get(&def.gvr, ns.as_deref(), &name).await.is_err() {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    }
                    client.create(&def.gvr, ns.as_deref(), desired).await?;
                    print_line("reconciled");
                    continue;
                }
                if let Some(rv) = crate::types::KubeObject::parse(&existing)
                    .metadata
                    .resource_version
                {
                    desired["metadata"]["resourceVersion"] = Value::String(rv.to_string());
                }
                if server_dry {
                    client
                        .raw_request(
                            "PUT",
                            &format!("{}?dryRun=All", def.gvr.object_path(ns.as_deref(), &name)),
                            Some(desired),
                        )
                        .await?;
                } else {
                    client
                        .replace(&def.gvr, ns.as_deref(), &name, desired)
                        .await?;
                }
                print_line("reconciled");
            }
            Err(e) if e.to_string().contains("NotFound") || e.to_string().contains("404") => {
                let mut desired = obj.clone();
                if let Some(ns) = &ns {
                    desired["metadata"]["namespace"] = Value::String(ns.clone());
                }
                if client_dry {
                    print_line("created");
                    continue;
                }
                if server_dry {
                    client
                        .raw_request(
                            "POST",
                            &format!("{}?dryRun=All", def.gvr.collection_path(ns.as_deref())),
                            Some(desired),
                        )
                        .await?;
                } else {
                    client.create(&def.gvr, ns.as_deref(), desired).await?;
                }
                print_line("created");
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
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
                // Subresources, non-resource URLs, wildcard (#146).
                let spec = if let Some(url) = resource.strip_prefix('/') {
                    json!({"nonResourceAttributes": {
                        "verb": verb,
                        "path": format!("/{url}"),
                    }})
                } else if resource == "*" {
                    json!({"resourceAttributes": {
                        "namespace": opts.namespace.clone().unwrap_or_default(),
                        "verb": verb,
                        "group": "*",
                        "resource": "*",
                        "name": name,
                    }})
                } else {
                    let (base, subresource) = match resource.split_once('/') {
                        Some((b, sub)) => (b, Some(sub.to_string())),
                        None => (resource.as_str(), None),
                    };
                    let def = resolve_def(client, base).await?;
                    let mut attrs = json!({
                        "namespace": scope_ns(opts, client, &def).unwrap_or(""),
                        "verb": verb,
                        "group": def.gvr.group,
                        "resource": def.gvr.resource,
                        "name": name,
                    });
                    if let Some(sub) = subresource {
                        attrs["subresource"] = Value::String(sub);
                    }
                    json!({"resourceAttributes": attrs})
                };
                let body = json!({
                    "apiVersion": "authorization.k8s.io/v1",
                    "kind": "SelfSubjectAccessReview",
                    "spec": spec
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

/// `auth whoami` table rows: Username, UID (when the server
/// reports one, #136), Groups, then Extra attributes.
pub(crate) fn whoami_rows(user: &t::UserInfo) -> Vec<Vec<String>> {
    let mut rows = vec![vec!["Username".into(), user.username.unwrap_or("").into()]];
    if let Some(uid) = user.uid.filter(|uid| !uid.is_empty()) {
        rows.push(vec!["UID".into(), uid.into()]);
    }
    rows.push(vec![
        "Groups".into(),
        format!(
            "[{}]",
            user.groups
                .as_ref()
                .map(|g| g.join(" "))
                .unwrap_or_default()
        ),
    ]);
    if let Some(extra) = &user.extra {
        for (key, values) in extra {
            rows.push(vec![
                format!("Extra: {key}"),
                format!("[{}]", values.join(" ")),
            ]);
        }
    }
    rows
}

async fn auth_dispatch_b(
    opts: &GlobalOpts,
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
                // -o json|yaml: the SelfSubjectReview itself,
                // like upstream (#136).
                match opts.output.as_deref() {
                    Some("json") => {
                        println!("{}", serde_json::to_string_pretty(&resp)?);
                        return Ok(());
                    }
                    Some(o @ ("yaml" | "kyaml")) => {
                        print!("{}", crate::yaml::to_output(o, &resp)?);
                        return Ok(());
                    }
                    _ => {}
                }
                let review = t::SelfSubjectReview::parse(&resp);
                let rows = whoami_rows(&review.status.user_info);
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

/// Fetch OpenAPI v3 per-GV doc, normalized to the v2
/// `definitions` shape the renderer walks; fall back to
/// /openapi/v2 only when v3 is unavailable (#146).
pub(crate) fn normalize_openapi_v3(doc: &Value) -> Value {
    let schemas = doc
        .pointer("/components/schemas")
        .cloned()
        .unwrap_or_else(|| json!({}));
    json!({"definitions": schemas})
}

async fn explain_openapi(client: &KubeClient, def: &ResourceDef) -> Result<Value> {
    let gv = if def.gvr.group.is_empty() {
        format!("api/{}", def.gvr.version)
    } else {
        format!("apis/{}/{}", def.gvr.group, def.gvr.version)
    };
    match client
        .raw_request("GET", &format!("/openapi/v3/{gv}"), None)
        .await
    {
        Ok(doc) if doc.pointer("/components/schemas").is_some() => Ok(normalize_openapi_v3(&doc)),
        _ => client.raw_request("GET", "/openapi/v2", None).await,
    }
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
    print!(
        "{}",
        explain_text(&client, target, args.recursive, args.api_version.as_deref()).await?
    );
    Ok(())
}

/// kubectl explain rendered to a string (CLI prints it, MCP
/// returns it in-process without a subprocess).
pub(crate) async fn explain_text(
    client: &KubeClient,
    target: &str,
    recursive: bool,
    api_version: Option<&str>,
) -> Result<String> {
    let mut out = String::new();
    let parts: Vec<&str> = target.split('.').collect();
    // Fully-qualified CRD: <plural>.<group>[.field...]; otherwise the
    // first segment is the resource and the rest is a field path.
    let (def, field_path): (ResourceDef, Vec<&str>) =
        if resolve(parts[0], &[]).is_some() || parts.len() == 1 {
            (resolve_def(client, parts[0]).await?, parts[1..].to_vec())
        } else {
            let mut found = None;
            for take in (1..=parts.len()).rev() {
                if let Ok(def) = resolve_def(client, &parts[..take].join(".")).await
                    && explain_candidate_ok(&def, &parts, take)
                {
                    found = Some((def, parts[take..].to_vec()));
                    break;
                }
            }
            match found {
                Some(pair) => pair,
                None => (resolve_def(client, parts[0]).await?, parts[1..].to_vec()),
            }
        };
    let openapi = explain_openapi(client, &def).await?;
    let definitions = openapi
        .get("definitions")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    // Find definition by kind + group.
    // --api-version=apps/v1beta1 (or v1) picks that GVK.
    let (want_group, want_version) = match &api_version.map(str::to_string) {
        Some(av) => match av.rsplit_once('/') {
            Some((g, v)) => (Some(g.to_string()), Some(v.to_string())),
            None => (Some(String::new()), Some(av.clone())),
        },
        None => (None, None),
    };
    let mut current: Option<Value> = definitions
        .values()
        .find(|d| {
            t::OpenApiDefinition::parse(d)
                .group_version_kinds
                .map(|gvks| {
                    gvks.iter().any(|g| {
                        g.kind == Some(def.kind.as_str())
                            && g.group == Some(def.gvr.group.as_str())
                            && want_group.as_deref().is_none_or(|wg| g.group == Some(wg))
                            && want_version
                                .as_deref()
                                .is_none_or(|wv| g.version == Some(wv))
                    })
                })
                .unwrap_or(false)
        })
        .cloned();
    let Some(schema) = current.take() else {
        bail!("error: couldn't find resource for \"{target}\"");
    };
    if !def.gvr.group.is_empty() {
        out.push_str(&format!(
            "GROUP:      {}
",
            def.gvr.group
        ));
    }
    out.push_str(&format!(
        "KIND:       {}
",
        def.kind
    ));
    out.push_str(&format!(
        "VERSION:    {}\n",
        want_version.as_deref().unwrap_or(&def.gvr.version)
    ));
    // Walk field path through $ref/properties.
    let _resolve_ref = |schema: &Value, definitions: &serde_json::Map<String, Value>| -> Value {
        if let Some(r) = schema.get("$ref").and_then(|v| v.as_str()) {
            let key = r
                .trim_start_matches("#/definitions/")
                .trim_start_matches("#/components/schemas/");
            if let Some(def) = definitions.get(key) {
                return def.clone();
            }
        }
        schema.clone()
    };
    let resolved = explain_walk(schema, &definitions, &field_path, &mut out)?;
    explain_props(&resolved, recursive, &definitions, &mut out);
    Ok(out)
}

fn explain_walk(
    mut schema: Value,
    definitions: &serde_json::Map<String, Value>,
    field_path: &[&str],
    out: &mut String,
) -> Result<Value> {
    let resolve_ref = |schema: &Value, definitions: &serde_json::Map<String, Value>| -> Value {
        if let Some(r) = schema.get("$ref").and_then(|v| v.as_str()) {
            let key = r
                .trim_start_matches("#/definitions/")
                .trim_start_matches("#/components/schemas/");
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
        out.push_str(&format!("\nFIELD: {last} <{ty}>\n\n"));
    }
    if let Some(desc) = resolved.get("description").and_then(|v| v.as_str()) {
        out.push_str(&format!(
            "\nDESCRIPTION:\n    {}\n",
            crate::ui::clean_lines(desc).replace('\n', "\n    ")
        ));
    }
    Ok(resolved)
}

/// kubectl-style type name for an OpenAPI schema: arrays are
/// `[]ContainerPort`, refs are the type name, maps are
/// `map[string]string` (#122).
pub(crate) fn explain_type_name(schema: &Value) -> String {
    if let Some(r) = schema.get("$ref").and_then(|v| v.as_str()) {
        let key = r
            .trim_start_matches("#/definitions/")
            .trim_start_matches("#/components/schemas/");
        return key.rsplit('.').next().unwrap_or(key).to_string();
    }
    match schema.get("type").and_then(|v| v.as_str()) {
        Some("array") => {
            let items = schema.get("items").cloned().unwrap_or(json!({}));
            format!("[]{}", explain_type_name(&items))
        }
        Some("object") => {
            if let Some(additional) = schema.get("additionalProperties") {
                format!("map[string]{}", explain_type_name(additional))
            } else {
                "Object".to_string()
            }
        }
        Some("integer") => match schema.get("format").and_then(|v| v.as_str()) {
            Some("int32") => "int32".to_string(),
            _ => "integer".to_string(),
        },
        Some("number") => "float".to_string(),
        Some(other) => other.to_string(),
        None => "Object".to_string(),
    }
}

fn explain_resolve_ref(schema: &Value, definitions: &serde_json::Map<String, Value>) -> Value {
    if let Some(r) = schema.get("$ref").and_then(|v| v.as_str()) {
        let key = r
            .trim_start_matches("#/definitions/")
            .trim_start_matches("#/components/schemas/");
        if let Some(def) = definitions.get(key) {
            return def.clone();
        }
    }
    // Array of objects: fields live on the item schema.
    if schema.get("type").and_then(|v| v.as_str()) == Some("array")
        && let Some(items) = schema.get("items")
    {
        return explain_resolve_ref(items, definitions);
    }
    schema.clone()
}

fn explain_props(
    resolved: &Value,
    recursive: bool,
    definitions: &serde_json::Map<String, Value>,
    out: &mut String,
) {
    if resolved
        .get("properties")
        .and_then(|v| v.as_object())
        .is_some()
    {
        out.push_str("\nFIELDS:\n");
        explain_props_at(resolved, recursive, definitions, 1, &mut Vec::new(), out);
    }
}

fn explain_props_at(
    resolved: &Value,
    recursive: bool,
    definitions: &serde_json::Map<String, Value>,
    depth: usize,
    seen_refs: &mut Vec<String>,
    out: &mut String,
) {
    let Some(props) = resolved.get("properties").and_then(|v| v.as_object()) else {
        return;
    };
    let required: Vec<&str> = resolved
        .get("required")
        .and_then(|v| v.as_array())
        .map(|r| r.iter().filter_map(|x| x.as_str()).collect())
        .unwrap_or_default();
    let indent = "  ".repeat(depth);
    for (name, prop) in props {
        let ty = explain_type_name(prop);
        let req = if depth == 1 && required.contains(&name.as_str()) {
            " -required-"
        } else {
            ""
        };
        out.push_str(&format!("{indent}{name}\t<{ty}>{req}\n"));
        let resolved_prop = explain_resolve_ref(prop, definitions);
        if depth == 1
            && !recursive
            && let Some(desc) = resolved_prop.get("description").and_then(|v| v.as_str())
        {
            for line in desc.lines() {
                out.push_str(&format!("    {}\n", crate::ui::clean_text(line)));
            }
            out.push('\n');
        }
        if recursive && depth < 12 {
            // Cycle guard on $ref type names along this path.
            let ref_key = prop
                .get("$ref")
                .and_then(|v| v.as_str())
                .map(|r| r.to_string())
                .or_else(|| {
                    prop.pointer("/items/$ref")
                        .and_then(|v| v.as_str())
                        .map(|r| r.to_string())
                });
            if let Some(key) = &ref_key {
                if seen_refs.contains(key) {
                    continue;
                }
                seen_refs.push(key.clone());
            }
            if resolved_prop.get("properties").is_some() {
                explain_props_at(
                    &resolved_prop,
                    recursive,
                    definitions,
                    depth + 1,
                    seen_refs,
                    out,
                );
            }
            if ref_key.is_some() {
                seen_refs.pop();
            }
        }
    }
}

#[cfg(test)]
mod whoami_tests {
    use super::*;

    #[test]
    fn whoami_rows_include_uid_136() {
        let resp = json!({
            "apiVersion": "authentication.k8s.io/v1",
            "kind": "SelfSubjectReview",
            "status": {"userInfo": {
                "username": "testuser", "uid": "1234",
                "groups": ["system:authenticated"]
            }}
        });
        let review = t::SelfSubjectReview::parse(&resp);
        assert_eq!(review.status.user_info.uid, Some("1234"));
        let rows = whoami_rows(&review.status.user_info);
        assert_eq!(rows[0], vec!["Username", "testuser"]);
        assert_eq!(rows[1], vec!["UID", "1234"]);
        assert_eq!(rows[2][0], "Groups");
        // No UID reported: no UID row.
        let resp = json!({"status": {"userInfo": {"username": "testuser"}}});
        let review = t::SelfSubjectReview::parse(&resp);
        let rows = whoami_rows(&review.status.user_info);
        assert!(rows.iter().all(|r| r[0] != "UID"), "{rows:?}");
    }
}

#[cfg(test)]
mod reconcile_tests_143 {
    use super::*;

    #[test]
    fn reconcile_additive_by_default_143() {
        let existing = json!({"kind": "Role", "rules": [
            {"verbs": ["get"], "resources": ["pods"]},
            {"verbs": ["list"], "resources": ["secrets"]}]});
        let desired = json!({"kind": "Role", "rules": [
            {"verbs": ["get"], "resources": ["pods"]}]});
        assert_eq!(
            reconcile_desired(&existing, &desired, false, false)["rules"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            reconcile_desired(&existing, &desired, true, false)["rules"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let existing = json!({"kind": "ClusterRoleBinding", "subjects": [
            {"kind": "User", "name": "admin"}, {"kind": "User", "name": "bob"}]});
        let desired = json!({"kind": "ClusterRoleBinding", "subjects": [
            {"kind": "User", "name": "bob"}]});
        assert_eq!(
            reconcile_desired(&existing, &desired, false, false)["subjects"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            reconcile_desired(&existing, &desired, false, true)["subjects"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
}
