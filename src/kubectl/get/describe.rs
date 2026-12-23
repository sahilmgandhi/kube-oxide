use super::*;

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
pub(crate) async fn describe_one(client: &KubeClient, def: &ResourceDef, obj: &Value) {
    for line in describe_kubectl(def, obj) {
        for part in line.split('\n') {
            println!(
                "{}",
                colorize_describe_line(&crate::ui::clean_text(part), color_enabled())
            );
        }
    }
    if def.gvr.resource == "services" {
        describe_service(client, obj).await;
    }
    if def.gvr.resource == "nodes" {
        describe_node(client, obj).await;
    }
    // Events for this object. Cluster-scoped objects (Node)
    // have no namespace: listing `namespaces//events` 404s,
    // and kubelet records Node events in `default`, so list
    // across namespaces with name+kind fieldSelector, like
    // kubectl.
    let events_gvr = Gvr::new("", "v1", "events");
    let (events_ns, events_selector) = describe_events_query(def, obj);
    // kubectl always prints the section (`Events: <none>`
    // when empty, #17); only a failed list omits it.
    if let Ok(events) = client
        .list_field_selector(&events_gvr, events_ns.as_deref(), &events_selector)
        .await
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

async fn describe_service(client: &KubeClient, obj: &Value) {
    let ep_gvr = Gvr::new("", "v1", "endpoints");
    let addrs = client
        .get(&ep_gvr, Some(obj_namespace(obj)), obj_name(obj))
        .await
        .ok()
        .and_then(|ep| {
            t::Endpoints::parse(&ep).subsets.map(|subsets| {
                subsets
                    .iter()
                    .flat_map(|subset| {
                        let ports: Vec<String> = subset
                            .ports
                            .as_ref()
                            .map(|ps| {
                                ps.iter()
                                    .filter_map(|p| p.port)
                                    .map(|p| p.to_string())
                                    .collect()
                            })
                            .unwrap_or_default();
                        subset
                            .addresses
                            .as_ref()
                            .map(|addrs| {
                                addrs
                                    .iter()
                                    .filter_map(|a| a.ip)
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

async fn describe_node(client: &KubeClient, obj: &Value) {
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
        .filter(|p| !matches!(t::Pod::parse(p).status.phase, Some("Succeeded" | "Failed")))
        .collect();
    println!("Non-terminated Pods:          ({})", live.len());
    println!(
        "  Namespace                   Name                                CPU Requests  CPU Limits  Memory Requests  Memory Limits  Age"
    );
    let (mut cpu_req, mut cpu_lim, mut mem_req, mut mem_lim) = (0.0, 0.0, 0.0, 0.0);
    for pod in &live {
        let (mut pc_r, mut pc_l, mut pm_r, mut pm_l) = (0.0, 0.0, 0.0, 0.0);
        let pod_typed = t::Pod::parse(pod);
        if let Some(cs) = &pod_typed.spec.containers {
            for c in cs {
                let resources = c.resources.as_ref();
                let req = |name: &str| resources.and_then(|r| r.request(name)).unwrap_or("0");
                let lim = |name: &str| resources.and_then(|r| r.limit(name)).unwrap_or("0");
                pc_r += crate::util::parse_cpu_millis(req("cpu"));
                pc_l += crate::util::parse_cpu_millis(lim("cpu"));
                pm_r += crate::util::parse_memory_bytes(req("memory"));
                pm_l += crate::util::parse_memory_bytes(lim("memory"));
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
    let node = t::Node::parse(obj);
    let alloc = |name: &str| {
        node.status
            .allocatable
            .as_ref()
            .and_then(|m| m.get(name))
            .and_then(|v| v.as_str())
            .unwrap_or("0")
    };
    let cpu_cap = crate::util::parse_cpu_millis(alloc("cpu"));
    let mem_cap = crate::util::parse_memory_bytes(alloc("memory"));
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
