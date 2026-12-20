// SPDX-License-Identifier: Apache-2.0
//! Read commands: get/describe/top/events/explain/auth and
//! api-resources/api-versions/cluster-info/version.

use super::*;

/// `kubectl get -f FILE|-|DIR|URL|GLOB [-R]` / `get -k DIR`:
/// fetch the objects the manifest names from the cluster and
/// print them in the requested format; `--watch`/`--watch-only`
/// then watches exactly those objects. Namespace: the
/// manifest's own namespace wins, an explicit `-n` must match
/// it (upstream errors on a conflict rather than overriding),
/// `-n` applies when the manifest omits one, else the context
/// namespace/default.
pub(crate) async fn cmd_get_filename(
    opts: &GlobalOpts,
    args: &super::typed::GetArgs,
) -> Result<()> {
    if !args.resources.is_empty() {
        bail!("error: -f/--filename and resource names cannot be specified together");
    }
    // Read/parse the manifest before connecting: a bad file is
    // a usage error, not masked by a cluster error.
    let manifests = load_manifests_or_kustomize(opts).await?;
    if manifests.is_empty() {
        bail!("error: no objects passed to get");
    }
    let single = manifests.len() == 1;
    let client = connect(opts).await?;
    let targets = fetch_manifest_targets(&client, opts, &manifests).await?;
    if !opts.watch_only {
        // Named manifest objects all missing + --ignore-not-found:
        // upstream is silent for table output (#98).
        let suppress_empty = targets.is_empty()
            && opts.ignore_not_found
            && matches!(opts.output.as_deref(), None | Some("wide" | "name"));
        if suppress_empty {
            if opts.watch {
                watch_manifest_targets(&client, opts, &targets).await?;
            }
            return Ok(());
        }
        let items: Vec<(ResourceDef, Value)> = targets
            .iter()
            .filter(|(_, _, _, obj)| !filter_objects(opts, vec![obj.clone()]).is_empty())
            .map(|(def, _, _, obj)| (def.clone(), obj.clone()))
            .collect();
        print_objects_mixed(opts, &items, single)?;
    }
    if opts.watch {
        watch_manifest_targets(&client, opts, &targets).await?;
    }
    Ok(())
}

/// One manifest-named live object: (def, namespace, name, object).
pub(crate) type ManifestTarget = (ResourceDef, Option<String>, String, Value);

/// Preflight every manifest object (kind resolves, name present,
/// namespace conflict) before fetching any, then GET each from
/// the cluster. --ignore-not-found skips missing ones. Returns
/// (def, namespace, name, live object) unfiltered: callers apply
/// selector filtering for printing, while `--watch` still
/// watches a currently-filtered-out object for later matches.
pub(crate) async fn fetch_manifest_targets(
    client: &KubeClient,
    opts: &GlobalOpts,
    manifests: &[Value],
) -> Result<Vec<ManifestTarget>> {
    let mut targets: Vec<(ResourceDef, Option<String>, String)> = Vec::new();
    for obj in manifests {
        let def = def_for_object(client, obj).await?;
        check_manifest_namespace(opts, &def, obj)?;
        if obj_name(obj).is_empty() {
            bail!(
                "error: {} object has no metadata.name",
                obj.get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("manifest")
            );
        }
        let ns = object_ns(opts, client, &def, obj);
        targets.push((def, ns, obj_name(obj).to_string()));
    }
    let mut items = Vec::new();
    for (def, ns, name) in targets {
        match client.get(&def.gvr, ns.as_deref(), &name).await {
            Ok(obj) => items.push((def, ns, name, obj)),
            Err(e)
                if opts.ignore_not_found
                    && (e.to_string().contains("NotFound") || e.to_string().contains("404")) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(items)
}

pub(crate) async fn fetch_manifest_objects(
    client: &KubeClient,
    opts: &GlobalOpts,
    manifests: &[Value],
) -> Result<Vec<(ResourceDef, Value)>> {
    Ok(fetch_manifest_targets(client, opts, manifests)
        .await?
        .into_iter()
        .filter(|(_, _, _, obj)| !filter_objects(opts, vec![obj.clone()]).is_empty())
        .map(|(def, _, _, obj)| (def, obj))
        .collect())
}

/// Watch the manifest-named objects: one collection watch per
/// (type, namespace) group, events filtered to the named
/// objects (and the selector), merged in arrival order.
async fn watch_manifest_targets(
    client: &KubeClient,
    opts: &GlobalOpts,
    targets: &[ManifestTarget],
) -> Result<()> {
    use futures::StreamExt;
    // Group names by (GVR, namespace), first-appearance order.
    type WatchGroup = (ResourceDef, Option<String>, Vec<String>, Vec<Value>);
    let mut groups: Vec<WatchGroup> = Vec::new();
    for (def, ns, name, obj) in targets {
        if let Some((_, _, names, objects)) = groups
            .iter_mut()
            .find(|(d, n, _, _)| d.gvr == def.gvr && n == ns)
        {
            if !names.contains(name) {
                names.push(name.clone());
            }
            objects.push(obj.clone());
        } else {
            groups.push((
                def.clone(),
                ns.clone(),
                vec![name.clone()],
                vec![obj.clone()],
            ));
        }
    }
    let multiple_types = groups.len() > 1;
    let mut streams = Vec::new();
    for (def, ns, names, objects) in groups {
        // Start from the collection's current resourceVersion so
        // the initial objects are not replayed as ADDED; a
        // get-only RBAC grant may refuse the list, in which case
        // the newest fetched object's resourceVersion is the
        // best available starting point.
        let rv = match client.list_with_rv(&def.gvr, ns.as_deref()).await {
            Ok((_, rv)) => rv.unwrap_or_else(|| "0".into()),
            Err(_) => objects
                .iter()
                .filter_map(|obj| {
                    obj.pointer("/metadata/resourceVersion")
                        .and_then(|v| v.as_str())
                        .and_then(|rv| rv.parse::<u64>().ok())
                })
                .max()
                .map(|rv| rv.to_string())
                .unwrap_or_else(|| "0".into()),
        };
        let stream = client.watch_stream(&def.gvr, ns.as_deref(), &rv).await?;
        streams.push(stream.map(move |item| (def.clone(), names.clone(), item)));
    }
    let mut merged = futures::stream::select_all(streams);
    let mut first = true;
    while let Some((def, names, item)) = merged.next().await {
        let line = item.map_err(|e| anyhow::anyhow!("error: watch {}: {e}", def.gvr.resource))?;
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if event.get("type").and_then(|v| v.as_str()) == Some("ERROR") {
            let message = event
                .pointer("/object/message")
                .and_then(|v| v.as_str())
                .unwrap_or("watch error");
            bail!(
                "error: watch {}: {}",
                def.gvr.resource,
                crate::ui::clean_text(message)
            );
        }
        let Some(obj) = event.get("object") else {
            continue;
        };
        if !names.iter().any(|name| name == obj_name(obj)) {
            continue;
        }
        if filter_objects(opts, vec![obj.clone()]).is_empty() {
            continue;
        }
        let mut obj = obj.clone();
        if multiple_types && opts.output.is_none() {
            let name = obj_name(&obj).to_string();
            obj["metadata"]["name"] = Value::String(format!("{}/{name}", def.kind.to_lowercase()));
        }
        // Header once: with --watch the initial table had it;
        // with --watch-only the first event carries it.
        let mut event_opts = opts.clone();
        if !(first && opts.watch_only) {
            event_opts.no_headers = true;
        }
        first = false;
        print_objects_mixed(&event_opts, &[(def, obj)], true)?;
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
    Ok(())
}

pub(crate) async fn cmd_get(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Get(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    if !opts.filename.is_empty() || args.kustomize.is_some() {
        return cmd_get_filename(opts, args).await;
    }
    if args.resources.is_empty() {
        bail!("error: You must specify the type of resource to get.");
    }
    let client = connect(opts).await?;
    // `get all` = pods, services, daemonsets, deployments, replicasets,
    // statefulsets, jobs, cronjobs (kubectl's list).
    let mut targets: Vec<(String, Vec<String>)> = Vec::new();
    for arg in &args.resources {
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
    // Plain/wide table output goes through server-side `as=Table`
    // (#54) unless the request needs full objects client-side:
    // --sort-by (arbitrary fields), --watch (event objects), or
    // selectors applied to named gets. Non-table output formats
    // (json/yaml/name/jsonpath/...) always fetch objects.
    let table_output = matches!(opts.output.as_deref(), None | Some("wide"))
        && !opts.watch
        && opts.sort_by.is_none();
    for (ty, names) in &targets {
        let def = resolve_def(&client, ty).await?;
        let ns = scope_ns(opts, &client, &def);
        let mut prefetched: Option<Vec<Value>> = None;
        if table_output
            && (names.is_empty() || (opts.selector.is_none() && opts.field_selector.is_none()))
        {
            let outcome = if names.is_empty() {
                client
                    .list_table(
                        &def.gvr,
                        ns,
                        opts.selector.as_deref(),
                        opts.field_selector.as_deref(),
                    )
                    .await?
            } else {
                let mut combined: Option<TableData> = None;
                let mut fallback = false;
                for name in names {
                    match client.get_table(&def.gvr, ns, name).await {
                        Ok(TableResult::Table(table)) if !fallback => match &mut combined {
                            Some(acc) => acc.rows.extend(table.rows),
                            None => combined = Some(table),
                        },
                        // Server answered plain JSON for some name:
                        // refetch all names as objects below.
                        Ok(_) => fallback = true,
                        Err(e)
                            if opts.ignore_not_found
                                && (e.to_string().contains("NotFound")
                                    || e.to_string().contains("404")) => {}
                        Err(e) => return Err(e),
                    }
                }
                if fallback {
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
                    TableResult::Objects(found)
                } else {
                    TableResult::Table(combined.unwrap_or(TableData {
                        columns: Vec::new(),
                        rows: Vec::new(),
                    }))
                }
            };
            match outcome {
                TableResult::Table(table) => {
                    any_objects |= !table.rows.is_empty();
                    if multiple_types && opts.output.is_none() && !first_type {
                        println!();
                    }
                    first_type = false;
                    // Named get, all missing, --ignore-not-found:
                    // upstream prints nothing at all (#81).
                    let suppress =
                        !names.is_empty() && table.rows.is_empty() && opts.ignore_not_found;
                    if !suppress
                        && !(multiple_types && table.rows.is_empty() && opts.output.is_none())
                    {
                        print_server_table(opts, &def, &table, multiple_types);
                    }
                    continue;
                }
                // JSON fallback: render client-side below, as before.
                TableResult::Objects(objects) => prefetched = Some(objects),
            }
        }
        let mut objects = if let Some(objects) = prefetched {
            objects
        } else if names.is_empty() {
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
        let suppress = !names.is_empty() && objects.is_empty() && opts.ignore_not_found;
        if !suppress
            && !opts.watch_only
            && !(multiple_types && objects.is_empty() && opts.output.is_none())
        {
            print_objects(opts, &def, &objects, names.len() == 1)?;
        }
        if opts.watch {
            watch_objects(&client, opts, &def).await?;
        }
    }
    if multiple_types
        && !any_objects
        && opts.output.is_none()
        && !opts.watch
        && !opts.ignore_not_found
    {
        eprintln!("No resources found");
    }
    Ok(())
}

/// Render a server-side Table (#54): priority-0 columns, plus
/// priority>0 columns for `-o wide`, headers uppercased like
/// kubectl. `--show-labels` appends LABELS from row metadata.
pub(crate) fn print_server_table(
    opts: &GlobalOpts,
    def: &ResourceDef,
    table: &TableData,
    multiple_types: bool,
) {
    let (headers, rows) = server_table_rows(opts, def, table, multiple_types);
    if rows.is_empty() && !opts.no_headers {
        if opts.all_namespaces || !def.namespaced {
            eprintln!("No resources found");
        } else {
            eprintln!(
                "No resources found in {} namespace.",
                opts.namespace.as_deref().unwrap_or("default")
            );
        }
        return;
    }
    print_table(&headers, &rows, opts.no_headers);
}

/// Headers/cells for a server-side Table, including the NAMESPACE
/// column kubectl prepends for `-A` on namespaced resources (#58;
/// the server Table itself never carries it).
pub(crate) fn server_table_rows(
    opts: &GlobalOpts,
    def: &ResourceDef,
    table: &TableData,
    multiple_types: bool,
) -> (Vec<String>, Vec<Vec<String>>) {
    let wide = opts.output.as_deref() == Some("wide");
    let mut indexes: Vec<usize> = table
        .columns
        .iter()
        .enumerate()
        .filter(|(_, col)| wide || col.priority == 0)
        .map(|(i, _)| i)
        .collect();
    if indexes.is_empty() {
        indexes = (0..table.columns.len()).collect();
    }
    let mut headers: Vec<String> = indexes
        .iter()
        .map(|&i| table.columns[i].name.to_uppercase())
        .collect();
    let mut rows: Vec<Vec<String>> = table
        .rows
        .iter()
        .map(|row| {
            indexes
                .iter()
                .map(|&i| row.cells.get(i).cloned().unwrap_or_default())
                .collect()
        })
        .collect();
    if opts.all_namespaces && def.namespaced && !headers.iter().any(|h| h == "NAMESPACE") {
        headers.insert(0, "NAMESPACE".into());
        for (row, cells) in table.rows.iter().zip(rows.iter_mut()) {
            cells.insert(0, row.namespace.clone());
        }
    }
    if multiple_types
        && opts.output.is_none()
        && let Some(name_idx) = headers.iter().position(|h| h == "NAME")
    {
        // kubectl prefixes NAME with kind/ when several types.
        for (row, cells) in table.rows.iter().zip(rows.iter_mut()) {
            if let Some(cell) = cells.get_mut(name_idx) {
                let name = if cell.is_empty() {
                    row.name.clone()
                } else {
                    cell.clone()
                };
                *cell = format!("{}/{name}", def.kind.to_lowercase());
            }
        }
    }
    if opts.show_labels {
        headers.push("LABELS".into());
        for (row, cells) in table.rows.iter().zip(rows.iter_mut()) {
            cells.push(if row.labels.is_empty() {
                "<none>".into()
            } else {
                row.labels
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join(",")
            });
        }
    }
    (headers, rows)
}

pub(crate) async fn watch_objects(
    client: &KubeClient,
    opts: &GlobalOpts,
    def: &ResourceDef,
) -> Result<()> {
    let ns = scope_ns(opts, client, def);
    let (_, rv) = client.list_with_rv(&def.gvr, ns).await?;
    let stream = client
        .watch_stream(&def.gvr, ns, rv.as_deref().unwrap_or("0"))
        .await?;
    use futures::StreamExt;
    let mut lines = stream;
    let mut first = true;
    while let Some(item) = lines.next().await {
        // Oversized watch event / broken stream: fail loudly
        // instead of silently exiting as if the watch ended.
        let line = item.map_err(|e| anyhow::anyhow!("error: watch {}: {e}", def.gvr.resource))?;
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
    let super::typed::TypedCommand::Describe(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    // describe (-f FILE|DIR|URL|GLOB [-R] | -k DIR | TYPE [NAME...]):
    // a manifest source names the objects, the cluster provides
    // the live state to describe (same fetch as get -f).
    let (client, items): (KubeClient, Vec<(ResourceDef, Value)>) =
        if !opts.filename.is_empty() || args.kustomize.is_some() {
            if !args.args.is_empty() {
                bail!("error: -f/--filename and resource names cannot be specified together");
            }
            let manifests = load_manifests_or_kustomize(opts).await?;
            if manifests.is_empty() {
                bail!("error: no objects passed to describe");
            }
            let client = connect(opts).await?;
            let items = fetch_manifest_objects(&client, opts, &manifests).await?;
            (client, items)
        } else {
            if args.args.is_empty() {
                bail!("error: You must specify the type of resource to describe.");
            }
            let client = connect(opts).await?;
            let (ty, names) = parse_type_names(&args.args);
            let def = resolve_def(&client, &ty).await?;
            let ns = scope_ns(opts, &client, &def);
            let objects = if names.is_empty() {
                filter_objects(opts, client.list(&def.gvr, ns).await?)
            } else {
                let mut found = Vec::new();
                for name in &names {
                    found.push(client.get(&def.gvr, ns, name).await?);
                }
                found
            };
            let items = objects.into_iter().map(|obj| (def.clone(), obj)).collect();
            (client, items)
        };
    for (i, (def, obj)) in items.iter().enumerate() {
        if i > 0 {
            println!("\n\n");
        }
        describe_one(&client, def, obj).await;
    }
    Ok(())
}

/// Describe one live object, including the service-endpoints,
/// node-pod-allocation, and events sections kubectl appends.
async fn describe_one(client: &KubeClient, def: &ResourceDef, obj: &Value) {
    for line in describe_kubectl(def, obj) {
        for part in line.split('\n') {
            println!(
                "{}",
                colorize_describe_line(&crate::ui::clean_text(part), color_enabled())
            );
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
    if def.gvr.resource == "nodes" {
        // Node lease (coordination.k8s.io) in kube-node-lease,
        // named after the node, as kubectl describe shows.
        let lease = client
            .get(
                &Gvr::new("coordination.k8s.io", "v1", "leases"),
                Some("kube-node-lease"),
                obj_name(obj),
            )
            .await
            .ok();
        for line in node_lease_lines(lease.as_ref()) {
            println!(
                "{}",
                colorize_describe_line(&crate::ui::clean_text(&line), color_enabled())
            );
        }
        let pods = client
            .list_field_selector(
                &Gvr::new("", "v1", "pods"),
                None,
                &format!("spec.nodeName={}", obj_name(obj)),
            )
            .await
            .unwrap_or_default();
        let live: Vec<&Value> = pods
            .iter()
            .filter(|p| {
                !matches!(
                    p.pointer("/status/phase").and_then(|v| v.as_str()),
                    Some("Succeeded" | "Failed")
                )
            })
            .collect();
        println!("Non-terminated Pods:          ({})", live.len());
        println!(
            "  Namespace                   Name                                CPU Requests  CPU Limits  Memory Requests  Memory Limits  Age"
        );
        let (mut cpu_req, mut cpu_lim, mut mem_req, mut mem_lim) = (0.0, 0.0, 0.0, 0.0);
        for pod in &live {
            let (mut pc_r, mut pc_l, mut pm_r, mut pm_l) = (0.0, 0.0, 0.0, 0.0);
            if let Some(cs) = pod.pointer("/spec/containers").and_then(|v| v.as_array()) {
                for c in cs {
                    let q = |ptr: &str| {
                        c.pointer(ptr)
                            .and_then(|v| v.as_str())
                            .unwrap_or("0")
                            .to_string()
                    };
                    pc_r += crate::util::parse_cpu_millis(&q("/resources/requests/cpu"));
                    pc_l += crate::util::parse_cpu_millis(&q("/resources/limits/cpu"));
                    pm_r += crate::util::parse_memory_bytes(&q("/resources/requests/memory"));
                    pm_l += crate::util::parse_memory_bytes(&q("/resources/limits/memory"));
                }
            }
            cpu_req += pc_r;
            cpu_lim += pc_l;
            mem_req += pm_r;
            mem_lim += pm_l;
            println!(
                "  {:<28}{:<36}{:<14}{:<12}{:<17}{:<15}{}",
                obj_namespace(pod),
                obj_name(pod),
                crate::client::format_cpu(pc_r),
                crate::client::format_cpu(pc_l),
                crate::client::format_memory(pm_r),
                crate::client::format_memory(pm_l),
                crate::resource::obj_age(pod, now_unix())
            );
        }
        let alloc = |ptr: &str| {
            obj.pointer(ptr)
                .and_then(|v| v.as_str())
                .unwrap_or("0")
                .to_string()
        };
        let cpu_cap = crate::util::parse_cpu_millis(&alloc("/status/allocatable/cpu"));
        let mem_cap = crate::util::parse_memory_bytes(&alloc("/status/allocatable/memory"));
        let pct = |used: f64, cap: f64| {
            if cap > 0.0 {
                format!("{}%", (used / cap * 100.0).round() as i64)
            } else {
                "0%".into()
            }
        };
        println!("Allocated resources:");
        println!("  (Total limits may be over 100 percent, i.e., overcommitted.)");
        println!("  Resource           Requests          Limits");
        println!("  --------           --------          ------");
        println!(
            "  cpu                {} ({})   {} ({})",
            crate::client::format_cpu(cpu_req),
            pct(cpu_req, cpu_cap),
            crate::client::format_cpu(cpu_lim),
            pct(cpu_lim, cpu_cap)
        );
        println!(
            "  memory             {} ({})   {} ({})",
            crate::client::format_memory(mem_req),
            pct(mem_req, mem_cap),
            crate::client::format_memory(mem_lim),
            pct(mem_lim, mem_cap)
        );
    }
    // Events for this object. Cluster-scoped objects (Node)
    // have no namespace: listing `namespaces//events` 404s,
    // and kubelet records Node events in `default`, so list
    // across namespaces with name+kind fieldSelector, like
    // kubectl.
    let events_gvr = Gvr::new("", "v1", "events");
    let (events_ns, events_selector) = describe_events_query(def, obj);
    if let Ok(events) = client
        .list_field_selector(&events_gvr, events_ns.as_deref(), &events_selector)
        .await
        && !events.is_empty()
    {
        for line in crate::describe::event_table_lines(&events, now_unix()) {
            // Event type/reason/from are cluster-controlled.
            println!(
                "{}",
                colorize_describe_line(&crate::ui::clean_text(&line), color_enabled())
            );
        }
    }
}

/// Namespace + fieldSelector for describe's events section:
/// namespaced objects scope to their namespace; cluster-scoped
/// objects list across namespaces (never `namespaces//`).
pub(crate) fn describe_events_query(def: &ResourceDef, obj: &Value) -> (Option<String>, String) {
    let namespace = if def.namespaced && !obj_namespace(obj).is_empty() {
        Some(obj_namespace(obj).to_string())
    } else {
        None
    };
    let selector = format!(
        "involvedObject.name={},involvedObject.kind={}",
        obj_name(obj),
        def.kind
    );
    (namespace, selector)
}

/// `Lease:` section lines for describe node; empty when the
/// lease could not be fetched.
pub(crate) fn node_lease_lines(lease: Option<&Value>) -> Vec<String> {
    let Some(lease) = lease else {
        return Vec::new();
    };
    let field = |ptr: &str| {
        lease
            .pointer(ptr)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("<unset>")
            .to_string()
    };
    vec![
        "Lease:".to_string(),
        format!("  HolderIdentity:  {}", field("/spec/holderIdentity")),
        format!("  AcquireTime:     {}", field("/spec/acquireTime")),
        format!("  RenewTime:       {}", field("/spec/renewTime")),
    ]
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

/// Filtered, ordered resources for `api-resources` (shared by
/// table/name/json/yaml): --namespaced, --api-group,
/// --verbs (all must be supported), --categories (any must
/// match); ordering core group first, then group, then name
/// (--sort-by=name|kind overrides).
pub(crate) fn filtered_api_resources<'a>(
    discovered: &'a [crate::client::DiscoveredResource],
    args: &super::typed::ApiResourcesArgs,
    sort_by: Option<&str>,
) -> Vec<&'a crate::client::DiscoveredResource> {
    let mut resources: Vec<&crate::client::DiscoveredResource> = discovered
        .iter()
        .filter(|res| {
            args.namespaced.is_none_or(|want| res.namespaced == want)
                && args
                    .api_group
                    .as_deref()
                    .is_none_or(|group| res.gvr.group == group)
                && args
                    .verbs
                    .iter()
                    .all(|verb| res.verbs.iter().any(|v| v == verb))
                && (args.categories.is_empty()
                    || args
                        .categories
                        .iter()
                        .any(|cat| res.categories.iter().any(|c| c == cat)))
        })
        .collect();
    match sort_by {
        Some("name") => resources.sort_by(|a, b| {
            a.gvr
                .resource
                .cmp(&b.gvr.resource)
                .then_with(|| a.gvr.group.cmp(&b.gvr.group))
                .then_with(|| a.gvr.version.cmp(&b.gvr.version))
        }),
        Some("kind") => resources.sort_by(|a, b| {
            a.kind
                .cmp(&b.kind)
                .then_with(|| a.gvr.resource.cmp(&b.gvr.resource))
                .then_with(|| a.gvr.group.cmp(&b.gvr.group))
        }),
        // kubectl order: core group first, then groups, name within.
        _ => resources.sort_by(|a, b| {
            (
                !a.gvr.group.is_empty(),
                &a.gvr.group,
                &a.gvr.resource,
                &a.gvr.version,
            )
                .cmp(&(
                    !b.gvr.group.is_empty(),
                    &b.gvr.group,
                    &b.gvr.resource,
                    &b.gvr.version,
                ))
        }),
    }
    let mut seen = std::collections::HashSet::new();
    resources.retain(|res| {
        seen.insert((
            res.gvr.group.clone(),
            res.gvr.version.clone(),
            res.gvr.resource.clone(),
        ))
    });
    resources
}

/// Headers/rows for `api-resources` table output; `-o wide`
/// adds VERBS and CATEGORIES (sorted/deduped for display).
pub(crate) fn api_resource_table(
    discovered: &[crate::client::DiscoveredResource],
    args: &super::typed::ApiResourcesArgs,
    sort_by: Option<&str>,
    wide: bool,
) -> (Vec<String>, Vec<Vec<String>>) {
    let resources = filtered_api_resources(discovered, args, sort_by);
    let mut headers: Vec<String> = ["NAME", "SHORTNAMES", "APIVERSION", "NAMESPACED", "KIND"]
        .iter()
        .map(|h| h.to_string())
        .collect();
    if wide {
        headers.push("VERBS".into());
        headers.push("CATEGORIES".into());
    }
    let rows = resources
        .iter()
        .map(|res| {
            let mut row = vec![
                res.gvr.resource.clone(),
                // Shortnames exactly as discovery returns them
                // (#75); no synthetic registry fallback.
                res.shortnames.join(","),
                if res.gvr.group.is_empty() {
                    res.gvr.version.clone()
                } else {
                    format!("{}/{}", res.gvr.group, res.gvr.version)
                },
                if res.namespaced { "true" } else { "false" }.into(),
                res.kind.clone(),
            ];
            if wide {
                let mut verbs = res.verbs.clone();
                verbs.sort();
                verbs.dedup();
                row.push(verbs.join(","));
                let mut categories = res.categories.clone();
                categories.sort();
                categories.dedup();
                row.push(categories.join(","));
            }
            row
        })
        .collect();
    (headers, rows)
}

/// `api-resources -o json|yaml` document: one APIResourceList
/// whose resources each carry their group/version (the
/// metav1.APIResource shape discovery itself returns; empty
/// shortNames/categories/group are omitted, Go omitempty).
pub(crate) fn api_resources_value(
    discovered: &[crate::client::DiscoveredResource],
    args: &super::typed::ApiResourcesArgs,
    sort_by: Option<&str>,
) -> Value {
    let resources: Vec<Value> = filtered_api_resources(discovered, args, sort_by)
        .iter()
        .map(|res| {
            let mut entry = json!({
                "name": res.gvr.resource,
                "singularName": res.singular_name,
                "namespaced": res.namespaced,
                "kind": res.kind,
                "verbs": res.verbs,
                "version": res.gvr.version,
            });
            if !res.gvr.group.is_empty() {
                entry["group"] = Value::String(res.gvr.group.clone());
            }
            if !res.shortnames.is_empty() {
                entry["shortNames"] = json!(res.shortnames);
            }
            if !res.categories.is_empty() {
                entry["categories"] = json!(res.categories);
            }
            entry
        })
        .collect();
    json!({
        "kind": "APIResourceList",
        "apiVersion": "v1",
        "resources": resources,
    })
}

pub(crate) async fn cmd_api_resources(opts: &GlobalOpts) -> Result<()> {
    // Aggregated discovery + disk cache (#54); --cached=false
    // forces a refetch, like kubectl.
    let super::typed::TypedCommand::ApiResources(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let use_cache = args.cached;
    // #75: warm cache must not invoke exec auth plugin
    let mut discovered = match use_cache
        .then(|| crate::client::cached_discovery(&make_cli(opts)))
        .flatten()
    {
        Some(cached) => cached,
        None => {
            connect(opts)
                .await?
                .discover_resources_cached(use_cache)
                .await?
        }
    };
    if discovered.is_empty() {
        // Server returned nothing usable: built-in registry as a
        // last resort (verbs/shortnames unknown, hence empty).
        discovered = registry()
            .into_iter()
            .map(|def| crate::client::DiscoveredResource {
                gvr: def.gvr,
                namespaced: def.namespaced,
                kind: def.kind,
                shortnames: Vec::new(),
                verbs: Vec::new(),
                categories: Vec::new(),
                singular_name: String::new(),
            })
            .collect();
    }
    match opts.output.as_deref() {
        Some("json") => {
            println!(
                "{}",
                serde_json::to_string_pretty(&api_resources_value(
                    &discovered,
                    args,
                    opts.sort_by.as_deref()
                ))?
            );
            return Ok(());
        }
        Some("yaml") => {
            print!(
                "{}",
                crate::yaml::to_string(&api_resources_value(
                    &discovered,
                    args,
                    opts.sort_by.as_deref()
                ))?
            );
            return Ok(());
        }
        _ => {}
    }
    let wide = opts.output.as_deref() == Some("wide");
    let (headers, rows) = api_resource_table(&discovered, args, opts.sort_by.as_deref(), wide);
    if opts.output.as_deref() == Some("name") {
        for row in &rows {
            // kubectl -o name: plural.group for grouped resources.
            let api = &row[2];
            match api.split_once('/') {
                Some((group, _)) => {
                    println!(
                        "{}.{}",
                        crate::ui::clean_text(&row[0]),
                        crate::ui::clean_text(group)
                    )
                }
                None => println!("{}", crate::ui::clean_text(&row[0])),
            }
        }
        return Ok(());
    }
    print_table(&headers, &rows, opts.no_headers);
    Ok(())
}

pub(crate) async fn cmd_api_versions(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    for v in client.api_versions().await? {
        println!("{}", crate::ui::clean_text(&v));
    }
    Ok(())
}

/// `version -o json|yaml` document, shaped like kubectl's:
/// clientVersion/kustomizeVersion, plus serverVersion (the raw
/// `/version` object) when the server was reached.
pub(crate) fn version_value(server: Option<Value>) -> Value {
    let version = env!("CARGO_PKG_VERSION");
    let mut parts = version.split('.');
    let major = parts.next().unwrap_or("0");
    let minor = parts.next().unwrap_or("0");
    let mut doc = json!({
        "clientVersion": {
            "major": major,
            "minor": minor,
            "gitVersion": format!("kube-oxide {version}"),
        },
        "kustomizeVersion": format!("kube-oxide {version}"),
    });
    if let Some(server) = server {
        doc["serverVersion"] = server;
    }
    doc
}

pub(crate) async fn cmd_version(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Version(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client_only = args.client;
    let mut server: Option<Value> = None;
    if !client_only {
        match connect(opts).await {
            Ok(client) => match client.raw_request("GET", "/version", None).await {
                Ok(doc) => server = Some(doc),
                Err(e) => eprintln!("error: {e}"),
            },
            Err(e) => eprintln!("error: {e}"),
        }
    }
    match opts.output.as_deref() {
        Some("json") => println!("{}", serde_json::to_string_pretty(&version_value(server))?),
        Some("yaml") => print!("{}", crate::yaml::to_string(&version_value(server))?),
        _ => {
            println!("Client Version: kube-oxide {}", env!("CARGO_PKG_VERSION"));
            println!(
                "Kustomize Version: kube-oxide {}",
                env!("CARGO_PKG_VERSION")
            );
            if let Some(server) = &server {
                let git = server
                    .get("gitVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                println!("Server Version: {}", crate::ui::clean_text(git));
            }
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
                            .map(|(_, pod, c, cpu, mem)| vec![pod, c, top_cpu(&cpu), top_mem(&mem)])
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
        other => bail!("error: unknown resource type \"{other}\" for top (pods|nodes)"),
    }
    Ok(())
}

pub(crate) async fn cmd_auth(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let super::typed::TypedCommand::Auth(auth) = &opts.typed else {
        unreachable!("dispatch")
    };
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
        "can-i" => {
            // kubectl auth can-i VERB RESOURCE [NAME]
            let verb = opts.rest.get(1).cloned().unwrap_or_default();
            let resource = opts.rest.get(2).cloned().unwrap_or_default();
            let name = opts.rest.get(3).cloned().unwrap_or_default();
            if verb.is_empty() || resource.is_empty() || opts.rest.len() > 4 {
                bail!("error: usage: auth can-i VERB RESOURCE [NAME]");
            }
            let def = resolve_def(&client, &resource).await?;
            let body = json!({
                "apiVersion": "authorization.k8s.io/v1",
                "kind": "SelfSubjectAccessReview",
                "spec": {"resourceAttributes": {
                    "namespace": scope_ns(opts, &client, &def).unwrap_or(""),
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
                return Err(crate::util::ExitError(1).into());
            }
            Ok(())
        }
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
        println!(
            "\nDESCRIPTION:\n    {}",
            crate::ui::clean_lines(desc).replace('\n', "\n    ")
        );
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{TableColumn, TableRow};

    fn pod_table() -> TableData {
        TableData {
            columns: vec![
                TableColumn {
                    name: "Name".into(),
                    priority: 0,
                },
                TableColumn {
                    name: "Ready".into(),
                    priority: 0,
                },
                TableColumn {
                    name: "IP".into(),
                    priority: 1,
                },
            ],
            rows: vec![TableRow {
                cells: vec!["coredns-abc".into(), "1/1".into(), "10.0.0.1".into()],
                name: "coredns-abc".into(),
                namespace: "kube-system".into(),
                labels: vec![("app".into(), "coredns".into())],
            }],
        }
    }

    fn def(namespaced: bool) -> ResourceDef {
        ResourceDef {
            gvr: Gvr::new("", "v1", "pods"),
            kind: "Pod".into(),
            namespaced,
            aliases: &[],
        }
    }

    #[test]
    fn describe_events_lease_and_explain_candidates() {
        // Cluster-scoped Node: no namespace (never
        // namespaces//), name+kind selector across namespaces.
        let node_def = ResourceDef {
            gvr: Gvr::new("", "v1", "nodes"),
            kind: "Node".into(),
            namespaced: false,
            aliases: &[],
        };
        let node = json!({"metadata": {"name": "node-1"}});
        let (ns, selector) = describe_events_query(&node_def, &node);
        assert_eq!(ns, None);
        assert_eq!(
            selector,
            "involvedObject.name=node-1,involvedObject.kind=Node"
        );
        // Namespaced object scopes to its namespace.
        let pod = json!({"metadata": {"name": "web", "namespace": "prod"}});
        let (ns, selector) = describe_events_query(&def(true), &pod);
        assert_eq!(ns.as_deref(), Some("prod"));
        assert_eq!(selector, "involvedObject.name=web,involvedObject.kind=Pod");
        // Lease section.
        let lease = json!({"spec": {"holderIdentity": "node-1",
            "acquireTime": "2026-12-19T00:00:00Z",
            "renewTime": "2026-12-19T01:00:00Z"}});
        let lines = node_lease_lines(Some(&lease));
        assert_eq!(lines[0], "Lease:");
        assert!(lines[1].contains("HolderIdentity:  node-1"), "{lines:?}");
        assert!(lines[3].contains("RenewTime:"), "{lines:?}");
        assert!(node_lease_lines(None).is_empty());
        // explain widgets.example.com.spec: the guessed
        // full-length candidate is rejected, the real
        // widgets.example.com candidate accepted.
        let parts: Vec<&str> = "widgets.example.com.spec".split('.').collect();
        let guessed = ResourceDef {
            gvr: Gvr::new("example.com.spec", "v1", "widgets"),
            kind: "widgets".into(),
            namespaced: true,
            aliases: &[],
        };
        assert!(!explain_candidate_ok(&guessed, &parts, 4));
        let real = ResourceDef {
            gvr: Gvr::new("example.com", "v1alpha1", "widgets"),
            kind: "Widget".into(),
            namespaced: true,
            aliases: &[],
        };
        assert!(explain_candidate_ok(&real, &parts, 3));
    }

    #[test]
    fn server_table_all_namespaces_prepends_namespace() {
        // #58: `get po -A` (also -o wide / --show-labels /
        // multiple types) must show NAMESPACE first.
        let table = pod_table();
        let opts = GlobalOpts {
            all_namespaces: true,
            ..Default::default()
        };
        let (headers, rows) = server_table_rows(&opts, &def(true), &table, false);
        assert_eq!(headers, ["NAMESPACE", "NAME", "READY"]);
        assert_eq!(rows, [["kube-system", "coredns-abc", "1/1"]]);

        let opts = GlobalOpts {
            all_namespaces: true,
            output: Some("wide".into()),
            show_labels: true,
            ..Default::default()
        };
        let (headers, rows) = server_table_rows(&opts, &def(true), &table, false);
        assert_eq!(headers, ["NAMESPACE", "NAME", "READY", "IP", "LABELS"]);
        assert_eq!(
            rows,
            [[
                "kube-system",
                "coredns-abc",
                "1/1",
                "10.0.0.1",
                "app=coredns"
            ]]
        );

        let opts = GlobalOpts {
            all_namespaces: true,
            ..Default::default()
        };
        let (headers, rows) = server_table_rows(&opts, &def(true), &table, true);
        assert_eq!(headers, ["NAMESPACE", "NAME", "READY"]);
        assert_eq!(rows, [["kube-system", "pod/coredns-abc", "1/1"]]);
    }

    #[test]
    fn server_table_no_namespace_without_all_namespaces_or_cluster_scoped() {
        let table = pod_table();
        let (headers, rows) = server_table_rows(&GlobalOpts::default(), &def(true), &table, false);
        assert_eq!(headers, ["NAME", "READY"]);
        assert_eq!(rows, [["coredns-abc", "1/1"]]);

        let opts = GlobalOpts {
            all_namespaces: true,
            ..Default::default()
        };
        let (headers, _) = server_table_rows(&opts, &def(false), &table, false);
        assert_eq!(headers, ["NAME", "READY"]);
    }

    #[test]
    fn version_output_json_and_yaml_shape() {
        let doc = version_value(None);
        assert_eq!(
            doc["clientVersion"]["gitVersion"],
            format!("kube-oxide {}", env!("CARGO_PKG_VERSION"))
        );
        assert!(doc["kustomizeVersion"].is_string());
        assert!(doc.get("serverVersion").is_none());
        let json = serde_json::to_string_pretty(&doc).unwrap();
        let parsed: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, doc);
        let yaml = crate::yaml::to_string(&doc).unwrap();
        assert!(yaml.contains("clientVersion:"), "{yaml}");
        assert!(yaml.contains("gitVersion:"), "{yaml}");
        let with_server = version_value(Some(json!({"gitVersion": "v1.30.0"})));
        assert_eq!(with_server["serverVersion"]["gitVersion"], "v1.30.0");
    }

    fn discovered(
        group: &str,
        version: &str,
        resource: &str,
        kind: &str,
        namespaced: bool,
        verbs: &[&str],
    ) -> crate::client::DiscoveredResource {
        crate::client::DiscoveredResource {
            gvr: Gvr::new(group, version, resource),
            namespaced,
            kind: kind.into(),
            shortnames: vec![],
            verbs: verbs.iter().map(|v| v.to_string()).collect(),
            categories: vec![],
            singular_name: resource.trim_end_matches('s').to_string(),
        }
    }

    #[test]
    fn api_resources_wide_verbs_and_filters() {
        let mut all = vec![
            discovered(
                "apps",
                "v1",
                "deployments",
                "Deployment",
                true,
                &["watch", "get", "list", "get"],
            ),
            discovered("", "v1", "pods", "Pod", true, &["get", "list", "watch"]),
            discovered("", "v1", "nodes", "Node", false, &["get", "list"]),
            discovered(
                "apps",
                "v1",
                "daemonsets",
                "DaemonSet",
                true,
                &["get", "list"],
            ),
        ];
        // pods/deployments are in category "all" upstream.
        all[0].categories = vec!["all".into()];
        all[1].categories = vec!["all".into()];
        all[1].shortnames = vec!["po".into()];
        let args = |rest: &[&str]| {
            let opts = parse_args_for(
                "api-resources",
                &rest.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            )
            .unwrap();
            let super::typed::TypedCommand::ApiResources(args) = opts.typed else {
                unreachable!()
            };
            args
        };
        // Wide adds VERBS + CATEGORIES (sorted, deduped); core first.
        let (headers, rows) = api_resource_table(&all, &args(&["-o", "wide"]), None, true);
        assert_eq!(
            headers,
            [
                "NAME",
                "SHORTNAMES",
                "APIVERSION",
                "NAMESPACED",
                "KIND",
                "VERBS",
                "CATEGORIES"
            ]
        );
        assert_eq!(rows[0][0], "nodes");
        assert_eq!(rows[1][0], "pods");
        assert_eq!(rows[1][6], "all");
        assert_eq!(rows[2][0], "daemonsets");
        assert_eq!(rows[2][6], "");
        assert_eq!(rows[3][5], "get,list,watch");
        assert_eq!(rows[3][6], "all");
        // --categories filters (any-match across repeats/commas).
        let (_, rows) = api_resource_table(&all, &args(&["--categories=all"]), None, false);
        assert_eq!(
            rows.iter().map(|r| r[0].as_str()).collect::<Vec<_>>(),
            ["pods", "deployments"]
        );
        let (_, rows) = api_resource_table(&all, &args(&["--categories=nope,all"]), None, false);
        assert_eq!(rows.len(), 2);
        let (_, rows) = api_resource_table(&all, &args(&["--categories=nope"]), None, false);
        assert!(rows.is_empty());
        // -o json|yaml document: APIResourceList, per-resource
        // group/version/singularName/categories/shortNames.
        let doc = api_resources_value(&all, &args(&["--categories=all"]), None);
        assert_eq!(doc["kind"], "APIResourceList");
        assert_eq!(doc["apiVersion"], "v1");
        let resources = doc["resources"].as_array().unwrap();
        assert_eq!(resources.len(), 2);
        assert_eq!(resources[0]["name"], "pods");
        assert_eq!(resources[0]["singularName"], "pod");
        assert_eq!(resources[0]["categories"], json!(["all"]));
        assert_eq!(resources[0]["shortNames"], json!(["po"]));
        assert!(resources[0].get("group").is_none());
        assert_eq!(resources[1]["group"], "apps");
        assert_eq!(resources[1]["version"], "v1");
        let yaml = crate::yaml::to_string(&doc).unwrap();
        assert!(yaml.contains("kind: APIResourceList"), "{yaml}");
        assert!(yaml.contains("categories:"), "{yaml}");
        // Filters: namespaced=false, api-group, verbs all-match.
        let (_, rows) = api_resource_table(&all, &args(&["--namespaced=false"]), None, false);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], "nodes");
        let (_, rows) = api_resource_table(&all, &args(&["--api-group=apps"]), None, false);
        assert_eq!(rows.len(), 2);
        let (_, rows) = api_resource_table(&all, &args(&["--verbs=list,watch"]), None, false);
        assert_eq!(
            rows.iter().map(|r| r[0].as_str()).collect::<Vec<_>>(),
            ["pods", "deployments"]
        );
        // --sort-by=name|kind.
        let (_, rows) = api_resource_table(&all, &args(&[]), Some("name"), false);
        assert_eq!(rows[0][0], "daemonsets");
        let (_, rows) = api_resource_table(&all, &args(&[]), Some("kind"), false);
        assert_eq!(rows[0][4], "DaemonSet");
    }

    #[tokio::test]
    async fn get_filename_fetches_manifest_objects_from_cluster() {
        use std::sync::{Arc, Mutex};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let paths = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = paths.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                    seen.lock().unwrap().push(path.clone());
                    let (status, body) = if path.contains("/configmaps/cm1") {
                        (
                            "200 OK",
                            json!({"apiVersion": "v1", "kind": "ConfigMap",
                                   "metadata": {"name": "cm1", "namespace": "prod",
                                                "labels": {"app": "web"}},
                                   "data": {"live": "yes"}}),
                        )
                    } else if path.contains("/services/svc") {
                        (
                            "200 OK",
                            json!({"apiVersion": "v1", "kind": "Service",
                                   "metadata": {"name": "svc", "namespace": "ctxns"}}),
                        )
                    } else {
                        (
                            "404 Not Found",
                            json!({"kind": "Status", "reason": "NotFound",
                                   "message": "not found"}),
                        )
                    };
                    let body = body.to_string();
                    let resp = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        let client = KubeClient::from_url(&format!("http://{addr}"), "ctxns").unwrap();
        // Multi-doc incl. manifest namespace (prod), no namespace
        // (context ctxns), and a missing object skipped via
        // --ignore-not-found. Live object wins over manifest data.
        let manifests = vec![
            json!({"apiVersion": "v1", "kind": "ConfigMap",
                   "metadata": {"name": "cm1", "namespace": "prod"}}),
            json!({"apiVersion": "v1", "kind": "Service",
                   "metadata": {"name": "svc"}}),
            json!({"apiVersion": "v1", "kind": "Pod",
                   "metadata": {"name": "ghost", "namespace": "prod"}}),
        ];
        let opts = GlobalOpts {
            ignore_not_found: true,
            ..Default::default()
        };
        let items = fetch_manifest_objects(&client, &opts, &manifests)
            .await
            .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].1["data"]["live"], "yes");
        assert_eq!(items[1].0.kind, "Service");
        let seen = paths.lock().unwrap().clone();
        assert!(
            seen.iter()
                .any(|p| p == "/api/v1/namespaces/prod/configmaps/cm1"),
            "{seen:?}"
        );
        assert!(
            seen.iter()
                .any(|p| p == "/api/v1/namespaces/ctxns/services/svc"),
            "{seen:?}"
        );
        // -n conflicting with the manifest namespace errors
        // before any fetch (upstream), it does not override.
        let before = paths.lock().unwrap().len();
        let opts = GlobalOpts {
            namespace: Some("staging".into()),
            ..Default::default()
        };
        assert!(
            fetch_manifest_objects(&client, &opts, &manifests[..1])
                .await
                .is_err()
        );
        assert_eq!(paths.lock().unwrap().len(), before);
        // -n matching / filling in is accepted; selector filters.
        let opts = GlobalOpts {
            namespace: Some("prod".into()),
            selector: Some("app=db".into()),
            ..Default::default()
        };
        let items = fetch_manifest_objects(&client, &opts, &manifests[..1])
            .await
            .unwrap();
        assert!(items.is_empty());
        // Nameless manifest object is a preflight error.
        let bad = vec![json!({"apiVersion": "v1", "kind": "Pod", "metadata": {}})];
        assert!(
            fetch_manifest_objects(&client, &GlobalOpts::default(), &bad)
                .await
                .is_err()
        );
    }
}
