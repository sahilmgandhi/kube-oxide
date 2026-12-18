// SPDX-License-Identifier: Apache-2.0
//! kubectl::get — split from the former monolithic kubectl.rs.

use super::*;

pub(crate) async fn cmd_get(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    if opts.rest.is_empty() {
        bail!("error: You must specify the type of resource to get.");
    }
    // `get all` = pods, services, daemonsets, deployments, replicasets,
    // statefulsets, jobs, cronjobs (kubectl's list).
    let mut targets: Vec<(String, Vec<String>)> = Vec::new();
    for arg in &opts.rest {
        if let Some((ty, name)) = arg.split_once('/') {
            // `get cm/a cm/b` is one combined table.
            if let Some(existing) = targets.iter_mut().find(|(t, _)| t == ty) {
                existing.1.push(name.to_string());
            } else {
                targets.push((ty.to_string(), vec![name.to_string()]));
            }
        } else if arg.contains(',') {
            for ty in arg.split(',') {
                targets.push((ty.to_string(), Vec::new()));
            }
        } else if arg == "all" {
            for ty in [
                "pods",
                "services",
                "daemonsets",
                "deployments",
                "replicasets",
                "statefulsets",
                "jobs",
                "cronjobs",
            ] {
                targets.push((ty.to_string(), Vec::new()));
            }
        } else if let Some(last) = targets.last_mut() {
            last.1.push(arg.clone());
        } else {
            targets.push((arg.clone(), Vec::new()));
        }
    }
    let multiple_types = targets.len() > 1;
    let mut first_type = true;
    let mut any_objects = false;
    for (ty, names) in &targets {
        let def = resolve_def(&client, ty).await?;
        let ns = scope_ns(opts, &def);
        let mut objects = if names.is_empty() {
            client.list(&def.gvr, ns).await?
        } else {
            let mut found = Vec::new();
            for name in names {
                match client.get(&def.gvr, ns, name).await {
                    Ok(obj) => found.push(obj),
                    Err(e)
                        if opts.ignore_not_found
                            && (e.to_string().contains("NotFound")
                                || e.to_string().contains("404")) => {}
                    Err(e) => return Err(e),
                }
            }
            found
        };
        objects = filter_objects(opts, objects);
        any_objects |= !objects.is_empty();
        sort_objects(opts, &mut objects);
        if multiple_types && opts.output.is_none() {
            // kubectl prefixes NAME with kind/ when several types.
            for obj in &mut objects {
                if let Some(name) = obj
                    .pointer_mut("/metadata/name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                {
                    obj["metadata"]["name"] =
                        Value::String(format!("{}/{name}", def.kind.to_lowercase()));
                }
            }
            if !first_type {
                println!();
            }
        }
        first_type = false;
        if !opts.watch_only && !(multiple_types && objects.is_empty() && opts.output.is_none()) {
            print_objects(opts, &def, &objects, names.len() == 1)?;
        }
        if opts.watch {
            watch_objects(&client, opts, &def).await?;
        }
    }
    if multiple_types && !any_objects && opts.output.is_none() && !opts.watch {
        eprintln!("No resources found");
    }
    Ok(())
}

pub(crate) async fn watch_objects(
    client: &KubeClient,
    opts: &GlobalOpts,
    def: &ResourceDef,
) -> Result<()> {
    let ns = scope_ns(opts, def);
    let (_, rv) = client.list_with_rv(&def.gvr, ns).await?;
    let stream = client
        .watch_stream(&def.gvr, ns, rv.as_deref().unwrap_or("0"))
        .await?;
    use futures::StreamExt;
    use futures::io::AsyncBufReadExt;
    let mut lines = stream.lines();
    let mut first = true;
    while let Some(Ok(line)) = lines.next().await {
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(obj) = event.get("object") {
            let objects = filter_objects(opts, vec![obj.clone()]);
            if !objects.is_empty() {
                // Header once: with --watch the initial table had it;
                // with --watch-only the first event carries it.
                let mut event_opts = opts.clone();
                if !(first && opts.watch_only) {
                    event_opts.no_headers = true;
                }
                first = false;
                print_objects(&event_opts, def, &objects, false)?;
            }
        }
    }
    Ok(())
}

pub(crate) async fn cmd_describe(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    if opts.rest.is_empty() {
        bail!("error: You must specify the type of resource to describe.");
    }
    let (ty, names) = parse_type_names(&opts.rest);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def);
    let objects = if names.is_empty() {
        filter_objects(opts, client.list(&def.gvr, ns).await?)
    } else {
        let mut found = Vec::new();
        for name in &names {
            found.push(client.get(&def.gvr, ns, name).await?);
        }
        found
    };
    for (i, obj) in objects.iter().enumerate() {
        if i > 0 {
            println!("\n\n");
        }
        for line in describe_kubectl(&def, obj) {
            for part in line.split('\n') {
                println!("{}", crate::ui::clean_text(part));
            }
        }
        if def.gvr.resource == "services" {
            let ep_gvr = Gvr::new("", "v1", "endpoints");
            let addrs = client
                .get(&ep_gvr, Some(obj_namespace(obj)), obj_name(obj))
                .await
                .ok()
                .and_then(|ep| {
                    ep.get("subsets").and_then(|v| v.as_array()).map(|subsets| {
                        subsets
                            .iter()
                            .flat_map(|subset| {
                                let ports: Vec<String> = subset
                                    .get("ports")
                                    .and_then(|v| v.as_array())
                                    .map(|ps| {
                                        ps.iter()
                                            .filter_map(|p| p.get("port").and_then(|v| v.as_i64()))
                                            .map(|p| p.to_string())
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                subset
                                    .get("addresses")
                                    .and_then(|v| v.as_array())
                                    .map(|addrs| {
                                        addrs
                                            .iter()
                                            .filter_map(|a| a.get("ip").and_then(|v| v.as_str()))
                                            .flat_map(|ip| {
                                                ports
                                                    .iter()
                                                    .map(move |port| format!("{ip}:{port}"))
                                                    .collect::<Vec<_>>()
                                            })
                                            .collect::<Vec<_>>()
                                    })
                                    .unwrap_or_default()
                            })
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                })
                .unwrap_or_default();
            println!(
                "Endpoints:         {}",
                if addrs.is_empty() {
                    "<none>".into()
                } else {
                    addrs
                }
            );
        }
        // Events for this object.
        let events_gvr = Gvr::new("", "v1", "events");
        if let Ok(events) = client
            .list_field_selector(
                &events_gvr,
                Some(obj_namespace(obj)),
                &format!("involvedObject.name={}", obj_name(obj)),
            )
            .await
            && !events.is_empty()
        {
            println!("\nEvents:");
            println!("  Type\tReason\tAge\tFrom\tMessage");
            for event in &events {
                println!(
                    "  {}\t{}\t{}\t{}\t{}",
                    event.get("type").and_then(|v| v.as_str()).unwrap_or(""),
                    event.get("reason").and_then(|v| v.as_str()).unwrap_or(""),
                    crate::resource::obj_age(event, now_unix()),
                    event
                        .pointer("/source/component")
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                    crate::ui::clean_text(
                        event.get("message").and_then(|v| v.as_str()).unwrap_or(""),
                    ),
                );
            }
        }
    }
    Ok(())
}

pub fn parse_type_names(rest: &[String]) -> (String, Vec<String>) {
    if rest.is_empty() {
        return (String::new(), Vec::new());
    }
    if let Some((ty, name)) = rest[0].split_once('/') {
        let mut names = vec![name.to_string()];
        names.extend_from_slice(&rest[1..]);
        (ty.to_string(), names)
    } else {
        (rest[0].clone(), rest[1..].to_vec())
    }
}

pub(crate) async fn cmd_api_resources(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let discovered = client.discover().await?;
    let mut rows: Vec<Vec<String>> = discovered
        .iter()
        .map(|(gvr, namespaced, kind)| {
            let shortnames = registry()
                .iter()
                .find(|def| def.gvr.resource == gvr.resource && def.gvr.group == gvr.group)
                .map(|def| {
                    def.aliases
                        .iter()
                        .filter(|a| {
                            **a != def.kind.to_lowercase()
                                && gvr.resource.trim_end_matches('s') != **a
                        })
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            vec![
                gvr.resource.clone(),
                shortnames,
                if gvr.group.is_empty() {
                    gvr.version.clone()
                } else {
                    format!("{}/{}", gvr.group, gvr.version)
                },
                if *namespaced { "true" } else { "false" }.into(),
                kind.clone(),
            ]
        })
        .collect();
    if rows.is_empty() {
        rows = registry()
            .iter()
            .map(|def| {
                vec![
                    def.gvr.resource.clone(),
                    def.aliases.join(","),
                    if def.gvr.group.is_empty() {
                        def.gvr.version.clone()
                    } else {
                        format!("{}/{}", def.gvr.group, def.gvr.version)
                    },
                    if def.namespaced { "true" } else { "false" }.into(),
                    def.kind.clone(),
                ]
            })
            .collect();
    }
    // kubectl order: core group first, then groups, name within.
    rows.sort_by(|a, b| {
        let group_of = |row: &Vec<String>| {
            if row[2].contains('/') {
                row[2].clone()
            } else {
                String::new()
            }
        };
        group_of(a)
            .cmp(&group_of(b))
            .then_with(|| a[0].cmp(&b[0]))
            .then_with(|| a[2].cmp(&b[2]))
    });
    rows.dedup();
    print_table(
        &[
            "NAME".into(),
            "SHORTNAMES".into(),
            "APIVERSION".into(),
            "NAMESPACED".into(),
            "KIND".into(),
        ],
        &rows,
        opts.no_headers,
    );
    Ok(())
}

pub(crate) async fn cmd_api_versions(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    for v in client.api_versions().await? {
        println!("{v}");
    }
    Ok(())
}

pub(crate) async fn cmd_version(opts: &GlobalOpts) -> Result<()> {
    let client_only = opts.has("--client");
    println!("Client Version: kube-oxide {}", env!("CARGO_PKG_VERSION"));
    println!(
        "Kustomize Version: kube-oxide {}",
        env!("CARGO_PKG_VERSION")
    );
    if !client_only {
        match connect(opts).await {
            Ok(client) => match client.server_version().await {
                Ok(v) => println!("Server Version: {v}"),
                Err(e) => eprintln!("error: {e}"),
            },
            Err(e) => eprintln!("error: {e}"),
        }
    }
    Ok(())
}

pub(crate) async fn cmd_cluster_info(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    println!(
        "Kubernetes control plane is running at {}",
        client.cluster_url.trim_end_matches('/')
    );
    let _ = client.server_version().await;
    println!("\nTo further debug and diagnose cluster problems, use 'kubectl cluster-info dump'.");
    Ok(())
}

pub(crate) async fn cmd_events(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let gvr = Gvr::new("", "v1", "events");
    let ns = if opts.all_namespaces {
        None
    } else {
        Some(opts.namespace.as_deref().unwrap_or("default"))
    };
    let mut events = filter_objects(opts, client.list(&gvr, ns).await?);
    events.sort_by(|a, b| {
        let ta = a
            .pointer("/metadata/creationTimestamp")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let tb = b
            .pointer("/metadata/creationTimestamp")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        ta.cmp(tb)
    });
    let now = now_unix();
    let rows: Vec<Vec<String>> = events
        .iter()
        .map(|e| {
            let count = e.get("count").and_then(|v| v.as_u64()).unwrap_or(1);
            let age = crate::resource::obj_age(e, now);
            let last = if count > 1 {
                format!("{age} (x{count} over {age})")
            } else {
                age
            };
            vec![
                last,
                e.get("type").and_then(|v| v.as_str()).unwrap_or("").into(),
                e.get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .into(),
                format!(
                    "{}/{}",
                    e.pointer("/involvedObject/kind")
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                    e.pointer("/involvedObject/name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                ),
                e.get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .into(),
            ]
        })
        .collect();
    print_table(
        &[
            "LAST SEEN".into(),
            "TYPE".into(),
            "REASON".into(),
            "OBJECT".into(),
            "MESSAGE".into(),
        ],
        &rows,
        opts.no_headers,
    );
    Ok(())
}

pub(crate) fn top_cpu(text: &str) -> String {
    // kubectl always millicores: 1001m, never unitless 1.0.
    format!("{}m", crate::client::parse_cpu_millis(text).round() as i64)
}

pub(crate) fn top_mem(text: &str) -> String {
    // kubectl top: consistent Mi.
    format!(
        "{}Mi",
        (crate::client::parse_memory_bytes(text) / 1048576.0).round() as i64
    )
}

pub(crate) async fn cmd_top(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let what = opts.rest.first().map(|s| s.as_str()).unwrap_or("pods");
    let ns = if opts.all_namespaces {
        None
    } else {
        Some(opts.namespace.as_deref().unwrap_or("default"))
    };
    match what {
        "pods" | "pod" | "po" => {
            let metrics = client.metrics("pods", ns).await;
            if metrics.is_empty() {
                bail!("error: Metrics API not available");
            }
            let mut rows: Vec<Vec<String>> = metrics
                .iter()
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
                                crate::client::parse_cpu_millis(cpu),
                                crate::client::parse_cpu_millis(&quantity(
                                    node,
                                    "/status/allocatable/cpu",
                                )),
                            ),
                            pct(
                                crate::client::parse_memory_bytes(mem),
                                crate::client::parse_memory_bytes(&quantity(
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
        other => bail!("error: unknown resource type \"{other}\" for top (pods|nodes)"),
    }
    Ok(())
}

pub(crate) async fn cmd_auth(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    match opts.rest.first().map(|s| s.as_str()) {
        Some("can-i") if opts.has("--list") && positionals(&opts.rest).len() <= 1 => {
            let ns = opts.namespace.clone().unwrap_or_else(|| "default".into());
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
            for (key, is_resource) in [("resourceRules", true), ("nonResourceRules", false)] {
                if let Some(rules) = resp
                    .pointer(&format!("/status/{key}"))
                    .and_then(|v| v.as_array())
                {
                    for rule in rules {
                        rows.push(vec![
                            if is_resource {
                                join_strs(rule, "resources")
                            } else {
                                String::new()
                            },
                            if is_resource {
                                String::new()
                            } else {
                                join_strs(rule, "nonResourceURLs")
                            },
                            join_strs(rule, "resourceNames"),
                            join_strs(rule, "verbs"),
                        ]);
                    }
                }
            }
            let (header, body) = rows.split_first().unwrap();
            print_table(header, body, false);
            Ok(())
        }
        Some("can-i") => {
            // kubectl auth can-i VERB RESOURCE [NAME]
            let verb = opts.rest.get(1).cloned().unwrap_or_default();
            let resource = opts.rest.get(2).cloned().unwrap_or_default();
            let name = opts.rest.get(3).cloned().unwrap_or_default();
            let def = resolve_def(&client, &resource).await?;
            let body = json!({
                "apiVersion": "authorization.k8s.io/v1",
                "kind": "SelfSubjectAccessReview",
                "spec": {"resourceAttributes": {
                    "namespace": if def.namespaced && !opts.all_namespaces {
                        opts.namespace.as_deref().unwrap_or("default")
                    } else { "" },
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
            let allowed = resp
                .pointer("/status/allowed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            println!("{}", if allowed { "yes" } else { "no" });
            if !allowed {
                std::process::exit(1);
            }
            Ok(())
        }
        Some("whoami") => {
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
            let user = resp
                .pointer("/status/userInfo")
                .cloned()
                .unwrap_or(json!({}));
            let mut rows = vec![
                vec![
                    "Username".into(),
                    user.get("username")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                ],
                vec![
                    "Groups".into(),
                    format!(
                        "[{}]",
                        user.get("groups")
                            .and_then(|v| v.as_array())
                            .map(|g| g
                                .iter()
                                .filter_map(|x| x.as_str())
                                .collect::<Vec<_>>()
                                .join(" "))
                            .unwrap_or_default()
                    ),
                ],
            ];
            if let Some(extra) = user.get("extra").and_then(|v| v.as_object()) {
                for (key, values) in extra {
                    let vals = values
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str())
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    rows.push(vec![format!("Extra: {key}"), format!("[{vals}]")]);
                }
            }
            print_table(&["ATTRIBUTE".into(), "VALUE".into()], &rows, false);
            Ok(())
        }
        _ => bail!("error: auth subcommands: can-i, whoami"),
    }
}

pub(crate) async fn cmd_explain(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let Some(target) = positional.first() else {
        bail!("error: You must specify the type of resource to explain.");
    };
    let recursive = opts.has("--recursive");
    let parts: Vec<&str> = target.split('.').collect();
    // Fully-qualified CRD: <plural>.<group>[.field...]; otherwise the
    // first segment is the resource and the rest is a field path.
    let (def, field_path): (ResourceDef, Vec<&str>) =
        if resolve(parts[0], &[]).is_some() || parts.len() == 1 {
            (resolve_def(&client, parts[0]).await?, parts[1..].to_vec())
        } else {
            let mut found = None;
            for take in (1..=parts.len()).rev() {
                if let Ok(def) = resolve_def(&client, &parts[..take].join(".")).await {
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
            d.pointer("/x-kubernetes-group-version-kind")
                .and_then(|v| v.as_array())
                .map(|gvks| {
                    gvks.iter().any(|g| {
                        g.get("kind").and_then(|v| v.as_str()) == Some(def.kind.as_str())
                            && g.get("group").and_then(|v| v.as_str())
                                == Some(def.gvr.group.as_str())
                    })
                })
                .unwrap_or(false)
        })
        .cloned();
    let Some(mut schema) = current.take() else {
        bail!("error: couldn't find resource for \"{target}\"");
    };
    if !def.gvr.group.is_empty() {
        println!("GROUP:      {}", def.gvr.group);
    }
    println!("KIND:       {}", def.kind);
    println!("VERSION:    {}", def.gvr.version);
    // Walk field path through $ref/properties.
    let resolve_ref = |schema: &Value, definitions: &serde_json::Map<String, Value>| -> Value {
        if let Some(r) = schema.get("$ref").and_then(|v| v.as_str()) {
            let key = r.trim_start_matches("#/definitions/");
            if let Some(def) = definitions.get(key) {
                return def.clone();
            }
        }
        schema.clone()
    };
    for field in &field_path {
        let mut resolved = resolve_ref(&schema, &definitions);
        // Traverse array items: pod.spec.containers.image
        if resolved.get("type").and_then(|v| v.as_str()) == Some("array")
            && let Some(items) = resolved.get("items").cloned()
        {
            resolved = resolve_ref(&items, &definitions);
        }
        let prop = resolved
            .pointer(&format!("/properties/{field}"))
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("error: field \"{field}\" does not exist"))?;
        schema = prop;
    }
    let mut resolved = resolve_ref(&schema, &definitions);
    if resolved.get("type").and_then(|v| v.as_str()) == Some("array")
        && let Some(items) = resolved.get("items").cloned()
    {
        // `explain pod.spec.containers` lists the item fields.
        let item_schema = resolve_ref(&items, &definitions);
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
        println!("\nDESCRIPTION:\n    {}", desc.replace('\n', "\n    "));
    }
    if let Some(props) = resolved.get("properties").and_then(|v| v.as_object()) {
        println!("\nFIELDS:");
        let required: Vec<&str> = resolved
            .get("required")
            .and_then(|v| v.as_array())
            .map(|r| r.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        for (name, prop) in props {
            let prop = resolve_ref(prop, &definitions);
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
                    let sub_prop = resolve_ref(sub_prop, &definitions);
                    let sub_ty = sub_prop
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("object");
                    println!("    {sub_name} <{sub_ty}>");
                }
            }
        }
    }
    Ok(())
}

// ---- write commands ----
