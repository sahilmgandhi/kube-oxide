// SPDX-License-Identifier: Apache-2.0
//! Extra tools: stern, tree, capacity, ctx/ns, popeye.

use super::*;

/// stern `--since 5m`: checked multiplication, so a huge value
/// errors instead of overflow-panicking / wrapping to a small
/// window.
pub(crate) fn parse_stern_since(v: &str) -> Result<u64> {
    let (num, mult) = match v.chars().last() {
        Some('s') => (&v[..v.len() - 1], 1u64),
        Some('m') => (&v[..v.len() - 1], 60),
        Some('h') => (&v[..v.len() - 1], 3600),
        Some('d') => (&v[..v.len() - 1], 86400),
        _ => (v, 1),
    };
    num.parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(mult))
        .ok_or_else(|| anyhow::anyhow!("error: invalid --since value: {v}"))
}

/// Cap stern fan-out: one log stream (and, in follow mode, one
/// connection + task) per matched container, so a broad query
/// over a huge cluster must not exhaust fds/tasks.
const MAX_STERN_STREAMS: usize = 512;

fn check_stern_match_count(matched: usize) -> Result<()> {
    if matched > MAX_STERN_STREAMS {
        bail!(
            "error: stern query matches {matched} containers (max {MAX_STERN_STREAMS}); narrow the query or selector"
        );
    }
    Ok(())
}

pub(crate) async fn cmd_stern(opts: &GlobalOpts) -> Result<()> {
    // stern: tail logs from all pods matching a regex query/selector.
    // Follows by default like upstream; --no-follow to exit after tail.
    let super::typed::TypedCommand::Stern(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let query = args.args.first().cloned().unwrap_or_default();
    if query.is_empty()
        && opts
            .selector
            .as_deref()
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
    {
        bail!("error: stern requires a pod query or -l selector");
    }
    let pod_re = if query.is_empty() {
        None
    } else {
        Some(
            crate::util::cached_regex(&query)
                .map_err(|e| anyhow::anyhow!("error: invalid pod query regex: {e}"))?,
        )
    };
    let container_re = match &args.container {
        Some(pattern) => Some(
            crate::util::cached_regex(pattern)
                .map_err(|e| anyhow::anyhow!("error: invalid container regex: {e}"))?,
        ),
        None => None,
    };
    let compile_all = |flag: &str, patterns: &[String]| -> Result<Vec<regex::Regex>> {
        patterns
            .iter()
            .map(|pattern| {
                crate::util::cached_regex(pattern)
                    .map_err(|e| anyhow::anyhow!("error: invalid {flag} regex: {e}"))
            })
            .collect()
    };
    let includes = compile_all("--include", &args.include)?;
    let excludes = compile_all("--exclude", &args.exclude)?;
    let line_ok = |line: &str| {
        (includes.is_empty() || includes.iter().any(|re| re.is_match(line)))
            && !excludes.iter().any(|re| re.is_match(line))
    };
    let since: Option<u64> = match &args.since {
        Some(v) => Some(parse_stern_since(v)?),
        None => None,
    };
    let timestamps = args.timestamps;
    let client = connect(opts).await?;
    let ns = if opts.all_namespaces {
        None
    } else {
        Some(effective_namespace(opts, &client))
    };
    let pods = client.list(&Gvr::new("", "v1", "pods"), ns).await?;
    let tail: u32 = match &args.tail {
        Some(v) => v
            .parse()
            .map_err(|_| anyhow::anyhow!("error: invalid --tail value: {v}"))?,
        None => 10,
    };
    let follow = !args.no_follow;
    let use_color = opts.color
        || (std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
            && std::io::IsTerminal::is_terminal(&std::io::stdout()));
    let colors: [&str; 6] = if use_color {
        [
            "\x1b[36m", "\x1b[32m", "\x1b[33m", "\x1b[35m", "\x1b[34m", "\x1b[31m",
        ]
    } else {
        [""; 6]
    };
    let reset = if use_color { "\x1b[0m" } else { "" };
    // (namespace, pod, container)
    let mut matched: Vec<(String, String, String)> = Vec::new();
    for pod in &pods {
        let name = obj_name(pod);
        let labels = pod
            .pointer("/metadata/labels")
            .cloned()
            .unwrap_or(json!({}));
        let selector_ok = opts
            .selector
            .as_deref()
            .map(|s| selector_matches(s, &labels))
            .unwrap_or(true);
        if !selector_ok || !pod_re.as_ref().map(|re| re.is_match(name)).unwrap_or(true) {
            continue;
        }
        let mut containers: Vec<String> = Vec::new();
        for ptr in ["/spec/containers", "/spec/initContainers"] {
            if let Some(cs) = pod.pointer(ptr).and_then(|v| v.as_array()) {
                for c in cs {
                    if ptr.ends_with("initContainers")
                        && c.get("restartPolicy").and_then(|v| v.as_str()) != Some("Always")
                    {
                        continue;
                    }
                    if let Some(cname) = c.get("name").and_then(|v| v.as_str())
                        && container_re
                            .as_ref()
                            .map(|re| re.is_match(cname))
                            .unwrap_or(true)
                    {
                        containers.push(cname.to_string());
                    }
                }
            }
        }
        for container in containers {
            matched.push((obj_namespace(pod).to_string(), name.to_string(), container));
        }
    }
    if matched.is_empty() {
        bail!("error: no pods match");
    }
    check_stern_match_count(matched.len())?;
    if follow {
        let mut handles = Vec::new();
        for (i, (pod_ns, name, container)) in matched.into_iter().enumerate() {
            let client = connect(opts).await?;
            let color = colors[i % colors.len()];
            let includes = includes.clone();
            let excludes = excludes.clone();
            handles.push(tokio::spawn(async move {
                match client
                    .pod_logs_stream(
                        &pod_ns,
                        &name,
                        Some(&container),
                        tail,
                        timestamps,
                        since,
                        crate::client::MAX_CLI_LOG_LINE_BYTES,
                    )
                    .await
                {
                    Ok(stream) => {
                        use futures::StreamExt;
                        let mut lines = stream;
                        while let Some(item) = lines.next().await {
                            let line = match item {
                                Ok(line) => line,
                                Err(e) => {
                                    eprintln!(
                                        "warning: logs for {}/{} {}: {e}",
                                        crate::ui::clean_text(&pod_ns),
                                        crate::ui::clean_text(&name),
                                        crate::ui::clean_text(&container)
                                    );
                                    break;
                                }
                            };
                            if (!includes.is_empty()
                                && !includes.iter().any(|re| re.is_match(&line)))
                                || excludes.iter().any(|re| re.is_match(&line))
                            {
                                continue;
                            }
                            println!(
                                "{color}{} {}{reset} {}",
                                crate::ui::clean_text(&name),
                                crate::ui::clean_text(&container),
                                crate::ui::clean_text(&line)
                            );
                        }
                    }
                    Err(e) => eprintln!(
                        "warning: logs for {}/{} {}: {e}",
                        crate::ui::clean_text(&pod_ns),
                        crate::ui::clean_text(&name),
                        crate::ui::clean_text(&container)
                    ),
                }
            }));
        }
        for handle in handles {
            let _ = handle.await;
        }
        return Ok(());
    }
    let mut failures = 0;
    for (i, (pod_ns, name, container)) in matched.iter().enumerate() {
        let color = colors[i % colors.len()];
        let text = match client
            .pod_logs_ts(
                pod_ns,
                name,
                Some(container),
                tail,
                false,
                since,
                timestamps,
            )
            .await
        {
            Ok(text) => text,
            Err(e) => {
                failures += 1;
                eprintln!(
                    "warning: logs for {}/{} {}: {e}",
                    crate::ui::clean_text(pod_ns),
                    crate::ui::clean_text(name),
                    crate::ui::clean_text(container)
                );
                continue;
            }
        };
        for line in text.lines() {
            if line_ok(line) {
                println!(
                    "{color}{} {}{reset} {}",
                    crate::ui::clean_text(name),
                    crate::ui::clean_text(container),
                    crate::ui::clean_text(line)
                );
            }
        }
    }
    if failures == matched.len() {
        bail!("error: failed to get logs from any matched pod");
    }
    Ok(())
}

pub(crate) async fn cmd_tree(opts: &GlobalOpts) -> Result<()> {
    // kubectl tree: ownership hierarchy.
    let super::typed::TypedCommand::Tree(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let name = names
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: specify a resource name"))?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let root = client.get(&def.gvr, ns.as_deref(), &name).await?;
    // Collect candidates via discovery (EndpointSlice, CRDs, ...),
    // not a hardcoded kind list.
    let mut all: Vec<Value> = Vec::new();
    let discovered = client.discover().await.unwrap_or_default();
    let mut seen_gvr = std::collections::HashSet::new();
    for (gvr, namespaced, kind) in discovered {
        if ns.is_some() && !namespaced {
            continue;
        }
        if gvr.resource == "events" {
            continue;
        }
        if !seen_gvr.insert(format!("{}/{}/{}", gvr.group, gvr.version, gvr.resource)) {
            continue;
        }
        let list_ns = if namespaced { ns.as_deref() } else { None };
        if let Ok(objects) = client.list(&gvr, list_ns).await {
            for mut obj in objects {
                if let Some(map) = obj.as_object_mut() {
                    // Tree only needs names/owners; never hold secret data.
                    map.remove("data");
                    map.remove("stringData");
                    map.insert("_kind".into(), json!(kind));
                }
                all.push(obj);
            }
        }
    }
    fn print_tree(
        obj: &Value,
        all: &[Value],
        line_prefix: &str,
        child_prefix: &str,
        depth: usize,
        visited: &mut std::collections::HashSet<String>,
    ) {
        let kind = obj
            .get("_kind")
            .and_then(|v| v.as_str())
            .or_else(|| obj.get("kind").and_then(|v| v.as_str()))
            .unwrap_or("");
        if color_enabled() {
            println!(
                "{line_prefix}\x1b[36m{}\x1b[0m/\x1b[1m{}\x1b[0m",
                crate::ui::clean_text(kind),
                crate::ui::clean_text(obj_name(obj))
            );
        } else {
            println!(
                "{line_prefix}{}/{}",
                crate::ui::clean_text(kind),
                crate::ui::clean_text(obj_name(obj))
            );
        }
        if depth > 8 {
            return;
        }
        let uid = obj
            .pointer("/metadata/uid")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if uid.is_empty() || !visited.insert(uid.to_string()) {
            return;
        }
        let children: Vec<&Value> = all
            .iter()
            .filter(|child| {
                child
                    .pointer("/metadata/ownerReferences")
                    .and_then(|v| v.as_array())
                    .map(|owners| {
                        owners
                            .iter()
                            .any(|o| o.get("uid").and_then(|v| v.as_str()) == Some(uid))
                    })
                    .unwrap_or(false)
            })
            .collect();
        for (i, child) in children.iter().enumerate() {
            let last = i + 1 == children.len();
            let branch = if last { "└── " } else { "├── " };
            let next_prefix = format!("{child_prefix}{}", if last { "    " } else { "│   " });
            print_tree(
                child,
                all,
                &format!("{child_prefix}{branch}"),
                &next_prefix,
                depth + 1,
                visited,
            );
        }
    }
    let mut root = root;
    if let Some(map) = root.as_object_mut() {
        map.insert("_kind".into(), json!(def.kind));
    }
    print_tree(
        &root,
        &all,
        "",
        "",
        0,
        &mut std::collections::HashSet::new(),
    );
    Ok(())
}

pub(crate) async fn cmd_capacity(opts: &GlobalOpts) -> Result<()> {
    // kube-capacity: requests/limits per node.
    let super::typed::TypedCommand::Capacity(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let nodes = client.list(&Gvr::new("", "v1", "nodes"), None).await?;
    let pod_ns = if opts.all_namespaces {
        None
    } else {
        opts.namespace.as_deref()
    };
    let pods = client.list(&Gvr::new("", "v1", "pods"), pod_ns).await?;
    let mut rows = Vec::new();
    let mut json_rows: Vec<Value> = Vec::new();
    let (mut t_pods, mut t_cpu_req, mut t_cpu_lim, mut t_mem_req, mut t_mem_lim) =
        (0usize, 0.0, 0.0, 0.0, 0.0);
    let (mut t_cpu_cap, mut t_mem_cap) = (0.0, 0.0);
    let util = if args.util {
        client.metrics("nodes", None).await
    } else {
        Default::default()
    };
    for node in &nodes {
        let name = obj_name(node);
        let quantity = |v: Option<&Value>| match v {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => "0".to_string(),
        };
        let cpu_cap = crate::util::parse_cpu_millis(&quantity(
            node.pointer("/status/allocatable/cpu")
                .or_else(|| node.pointer("/status/capacity/cpu")),
        ));
        let mem_cap = crate::util::parse_memory_bytes(&quantity(
            node.pointer("/status/allocatable/memory")
                .or_else(|| node.pointer("/status/capacity/memory")),
        ));
        let (mut cpu_req, mut cpu_lim, mut mem_req, mut mem_lim) = (0.0, 0.0, 0.0, 0.0);
        let mut pod_count = 0;
        for pod in &pods {
            if pod.pointer("/spec/nodeName").and_then(|v| v.as_str()) != Some(name) {
                continue;
            }
            // Terminal pods hold no node capacity.
            if matches!(
                pod.pointer("/status/phase").and_then(|v| v.as_str()),
                Some("Succeeded" | "Failed")
            ) {
                continue;
            }
            pod_count += 1;
            // Effective: max(app+sidecars, largest one-shot init +
            // sidecars) + overhead. Native sidecars (initContainers
            // with restartPolicy: Always) run alongside app containers.
            let sum = |ptr: &str, parse: fn(&str) -> f64| -> f64 {
                let app: f64 = pod
                    .pointer("/spec/containers")
                    .and_then(|v| v.as_array())
                    .map(|cs| cs.iter().map(|c| parse(&quantity(c.pointer(ptr)))).sum())
                    .unwrap_or(0.0);
                let (mut sidecar, mut init) = (0.0f64, 0.0f64);
                if let Some(cs) = pod
                    .pointer("/spec/initContainers")
                    .and_then(|v| v.as_array())
                {
                    for c in cs {
                        let v = parse(&quantity(c.pointer(ptr)));
                        if c.get("restartPolicy").and_then(|r| r.as_str()) == Some("Always") {
                            sidecar += v;
                        } else {
                            init = init.max(v);
                        }
                    }
                }
                (app + sidecar).max(init + sidecar)
            };
            cpu_req += sum("/resources/requests/cpu", crate::util::parse_cpu_millis)
                + crate::util::parse_cpu_millis(&quantity(pod.pointer("/spec/overhead/cpu")));
            cpu_lim += sum("/resources/limits/cpu", crate::util::parse_cpu_millis);
            mem_req += sum(
                "/resources/requests/memory",
                crate::util::parse_memory_bytes,
            ) + crate::util::parse_memory_bytes(&quantity(
                pod.pointer("/spec/overhead/memory"),
            ));
            mem_lim += sum("/resources/limits/memory", crate::util::parse_memory_bytes);
        }
        let pct = |used: f64, cap: f64| {
            if cap > 0.0 {
                format!("{:.0}%", used / cap * 100.0)
            } else {
                "-".into()
            }
        };
        t_pods += pod_count;
        t_cpu_req += cpu_req;
        t_cpu_lim += cpu_lim;
        t_mem_req += mem_req;
        t_mem_lim += mem_lim;
        t_cpu_cap += cpu_cap;
        t_mem_cap += mem_cap;
        json_rows.push(json!({
            "node": name, "pods": pod_count,
            "cpuRequestsMillis": cpu_req, "cpuLimitsMillis": cpu_lim,
            "memoryRequestsBytes": mem_req, "memoryLimitsBytes": mem_lim,
            "cpuAllocatableMillis": cpu_cap, "memoryAllocatableBytes": mem_cap,
        }));
        let mut row = vec![
            name.to_string(),
            pod_count.to_string(),
            format!("{:.0}m/{}", cpu_req, pct(cpu_req, cpu_cap)),
            format!("{:.0}m/{}", cpu_lim, pct(cpu_lim, cpu_cap)),
            format!("{:.0}Mi/{}", mem_req / 1048576.0, pct(mem_req, mem_cap)),
            format!("{:.0}Mi/{}", mem_lim / 1048576.0, pct(mem_lim, mem_cap)),
        ];
        if args.util {
            match util.get(name) {
                Some((cpu, mem)) => {
                    row.push(format!(
                        "{:.0}m/{}",
                        crate::util::parse_cpu_millis(cpu),
                        pct(crate::util::parse_cpu_millis(cpu), cpu_cap)
                    ));
                    row.push(format!(
                        "{:.0}Mi/{}",
                        crate::util::parse_memory_bytes(mem) / 1048576.0,
                        pct(crate::util::parse_memory_bytes(mem), mem_cap)
                    ));
                }
                None => {
                    row.push("-".into());
                    row.push("-".into());
                }
            }
        }
        rows.push(row);
    }
    let pct = |used: f64, cap: f64| {
        if cap > 0.0 {
            format!("{:.0}%", used / cap * 100.0)
        } else {
            "-".into()
        }
    };
    json_rows.push(json!({
        "node": "*", "pods": t_pods,
        "cpuRequestsMillis": t_cpu_req, "cpuLimitsMillis": t_cpu_lim,
        "memoryRequestsBytes": t_mem_req, "memoryLimitsBytes": t_mem_lim,
        "cpuAllocatableMillis": t_cpu_cap, "memoryAllocatableBytes": t_mem_cap,
    }));
    if opts.output.as_deref() == Some("json") {
        println!("{}", serde_json::to_string_pretty(&json_rows)?);
        return Ok(());
    }
    let mut total_row = vec![
        "*".into(),
        t_pods.to_string(),
        format!("{:.0}m/{}", t_cpu_req, pct(t_cpu_req, t_cpu_cap)),
        format!("{:.0}m/{}", t_cpu_lim, pct(t_cpu_lim, t_cpu_cap)),
        format!(
            "{:.0}Mi/{}",
            t_mem_req / 1048576.0,
            pct(t_mem_req, t_mem_cap)
        ),
        format!(
            "{:.0}Mi/{}",
            t_mem_lim / 1048576.0,
            pct(t_mem_lim, t_mem_cap)
        ),
    ];
    if args.util {
        total_row.push("-".into());
        total_row.push("-".into());
    }
    rows.push(total_row);
    let mut headers: Vec<String> = [
        "NODE",
        "PODS",
        "CPU REQUESTS",
        "CPU LIMITS",
        "MEM REQUESTS",
        "MEM LIMITS",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if args.util {
        headers.push("CPU UTIL".into());
        headers.push("MEM UTIL".into());
    }
    print_table(&headers, &rows, opts.no_headers);
    if args.pods {
        let mut pod_rows = Vec::new();
        for pod in &pods {
            if matches!(
                pod.pointer("/status/phase").and_then(|v| v.as_str()),
                Some("Succeeded" | "Failed")
            ) {
                continue;
            }
            pod_rows.push(vec![
                pod.pointer("/spec/nodeName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<none>")
                    .into(),
                obj_namespace(pod).into(),
                obj_name(pod).into(),
            ]);
        }
        pod_rows.sort();
        println!();
        print_table(
            &["NODE".into(), "NAMESPACE".into(), "POD".into()],
            &pod_rows,
            opts.no_headers,
        );
    }
    Ok(())
}

pub(crate) async fn cmd_ctx_ns(opts: &GlobalOpts, namespace_mode: bool) -> Result<()> {
    // kubectx/kubens: list, switch, delete, unset, current, rename, previous.
    let tool = if namespace_mode { "ns" } else { "ctx" };
    // Typed ctx/ns args replicate the exact-match flag scan
    // (-d swallows following names, --flag=value is invalid).
    let (positional, delete, unset, current_flag, invalid_flag) = match &opts.typed {
        super::typed::TypedCommand::Ctx(a) => (
            a.args.clone(),
            a.delete.clone(),
            a.unset,
            a.current,
            a.invalid_flag.clone(),
        ),
        super::typed::TypedCommand::Ns(a) => (
            a.args.clone(),
            Vec::new(),
            a.unset,
            a.current,
            a.invalid_flag.clone(),
        ),
        _ => unreachable!("dispatch"),
    };
    if let Some(arg) = invalid_flag {
        bail!(
            "error: unknown flag {} for {tool}",
            crate::ui::clean_text(&arg)
        );
    }
    if positional.len() > 1 {
        bail!("error: expected at most one argument");
    }

    if namespace_mode {
        let (contexts, current) = merged_contexts(opts)?;
        let current = current.ok_or_else(|| anyhow::anyhow!("error: no current-context set"))?;
        let current_ns = contexts
            .iter()
            .find(|c| c.get("name").and_then(|v| v.as_str()) == Some(current.as_str()))
            .and_then(|c| c.pointer("/context/namespace"))
            .and_then(|v| v.as_str())
            .map(String::from);
        // Write namespace into the file that holds the current context.
        let set_namespace = |ns: Option<&str>| -> Result<()> {
            for path in crate::util::kubeconfig_paths(opts.kubeconfig.as_deref()) {
                let mut config = load_kubeconfig(&path)?;
                let mut found = false;
                if let Some(entries) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                    for entry in entries.iter_mut() {
                        if entry.get("name").and_then(|v| v.as_str()) == Some(current.as_str()) {
                            found = true;
                            match ns {
                                Some(ns) => {
                                    entry["context"]["namespace"] = Value::String(ns.to_string())
                                }
                                None => {
                                    if let Some(ctx) =
                                        entry.get_mut("context").and_then(|v| v.as_object_mut())
                                    {
                                        ctx.remove("namespace");
                                    }
                                }
                            }
                        }
                    }
                }
                if found {
                    return save_kubeconfig(&path, &config);
                }
            }
            bail!(
                "error: context \"{}\" not found in kubeconfig",
                crate::ui::clean_text(&current)
            )
        };
        if unset {
            set_namespace(None)?;
            println!(
                "Namespace unset for context \"{}\".",
                crate::ui::clean_text(&current)
            );
            return Ok(());
        }
        if current_flag {
            println!(
                "{}",
                crate::ui::clean_text(current_ns.as_deref().unwrap_or("default"))
            );
            return Ok(());
        }
        if let Some(ns) = positional.first() {
            let ns = if ns == "-" {
                read_previous(opts, "namespace")
                    .ok_or_else(|| anyhow::anyhow!("error: no previous namespace"))?
            } else {
                ns.clone()
            };
            // Verify namespace exists before writing.
            let client = connect(opts).await?;
            client
                .get(&Gvr::new("", "v1", "namespaces"), None, &ns)
                .await
                .map_err(|_| {
                    anyhow::anyhow!(
                        "error: namespace \"{}\" not found",
                        crate::ui::clean_text(&ns)
                    )
                })?;
            let prev = current_ns.as_deref().unwrap_or("default");
            if prev != ns {
                write_previous(opts, "namespace", prev);
            }
            set_namespace(Some(&ns))?;
            println!("Active namespace is \"{}\".", crate::ui::clean_text(&ns));
            return Ok(());
        }
        let client = connect(opts).await?;
        let namespaces = client.list(&Gvr::new("", "v1", "namespaces"), None).await?;
        for ns in namespaces {
            println!("{}", crate::ui::clean_text(obj_name(&ns)));
        }
        return Ok(());
    }

    // ctx mode
    if !delete.is_empty() {
        for name in &delete {
            let mut removed = false;
            for path in crate::util::kubeconfig_paths(opts.kubeconfig.as_deref()) {
                let mut config = load_kubeconfig(&path)?;
                let mut changed = false;
                if let Some(entries) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                    let before = entries.len();
                    entries
                        .retain(|c| c.get("name").and_then(|v| v.as_str()) != Some(name.as_str()));
                    changed = entries.len() != before;
                }
                if changed {
                    removed = true;
                    if config.get("current-context").and_then(|v| v.as_str()) == Some(name.as_str())
                        && let Some(map) = config.as_object_mut()
                    {
                        map.remove("current-context");
                    }
                    save_kubeconfig(&path, &config)?;
                    println!(
                        "Deleted context {} from {}",
                        crate::ui::clean_text(name),
                        crate::ui::clean_text(&path)
                    );
                }
            }
            if !removed {
                bail!(
                    "error: no context exists with the name: \"{}\"",
                    crate::ui::clean_text(name)
                );
            }
        }
        return Ok(());
    }
    if unset {
        for path in crate::util::kubeconfig_paths(opts.kubeconfig.as_deref()) {
            let mut config = load_kubeconfig(&path)?;
            if let Some(map) = config.as_object_mut()
                && map.remove("current-context").is_some()
            {
                save_kubeconfig(&path, &config)?;
            }
        }
        println!("Unset current context.");
        return Ok(());
    }
    let (contexts, current) = merged_contexts(opts)?;
    if current_flag {
        match &current {
            Some(name) => println!("{}", crate::ui::clean_text(name)),
            None => bail!("error: no current-context set"),
        }
        return Ok(());
    }
    if let Some(arg) = positional.first() {
        // Rename: ctx new=old
        if let Some((new, old)) = arg.split_once('=') {
            if new.is_empty() || old.is_empty() {
                bail!("error: you must specify the old and new context names");
            }
            if contexts
                .iter()
                .any(|c| c.get("name").and_then(|v| v.as_str()) == Some(new))
            {
                bail!(
                    "error: context \"{}\" already exists",
                    crate::ui::clean_text(new)
                );
            }
            let mut renamed = false;
            for path in crate::util::kubeconfig_paths(opts.kubeconfig.as_deref()) {
                let mut config = load_kubeconfig(&path)?;
                let mut changed = false;
                if let Some(entries) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                    for entry in entries.iter_mut() {
                        if entry.get("name").and_then(|v| v.as_str()) == Some(old) {
                            entry["name"] = Value::String(new.to_string());
                            changed = true;
                        }
                    }
                }
                if changed {
                    renamed = true;
                    if config.get("current-context").and_then(|v| v.as_str()) == Some(old) {
                        config["current-context"] = Value::String(new.to_string());
                    }
                    save_kubeconfig(&path, &config)?;
                }
            }
            if !renamed {
                bail!(
                    "error: no context exists with the name: \"{}\"",
                    crate::ui::clean_text(old)
                );
            }
            println!(
                "Context \"{}\" renamed to \"{}\".",
                crate::ui::clean_text(old),
                crate::ui::clean_text(new)
            );
            return Ok(());
        }
        let target = if arg == "-" {
            read_previous(opts, "context")
                .ok_or_else(|| anyhow::anyhow!("error: no previous context"))?
        } else {
            arg.clone()
        };
        if !contexts
            .iter()
            .any(|c| c.get("name").and_then(|v| v.as_str()) == Some(target.as_str()))
        {
            bail!(
                "error: no context exists with the name: \"{}\"",
                crate::ui::clean_text(&target)
            );
        }
        if let Some(prev) = &current
            && prev != &target
        {
            write_previous(opts, "context", prev);
        }
        // current-context is written to the first kubeconfig file,
        // matching kubectl's merge behavior.
        let first = crate::util::kubeconfig_paths(opts.kubeconfig.as_deref())
            .into_iter()
            .next()
            .unwrap_or_default();
        let mut config = load_kubeconfig(&first)?;
        config["current-context"] = Value::String(target.clone());
        save_kubeconfig(&first, &config)?;
        println!(
            "Switched to context \"{}\".",
            crate::ui::clean_text(&target)
        );
        return Ok(());
    }
    for entry in &contexts {
        let raw_name = entry.get("name").and_then(|v| v.as_str()).unwrap_or("");
        // Kubeconfig-controlled: strip terminal escapes/bidi.
        let name = crate::ui::clean_text(raw_name);
        if Some(raw_name) == current.as_deref() {
            if opts.color {
                println!("\x1b[32m* {name}\x1b[0m");
            } else {
                println!("* {name}");
            }
        } else {
            println!("  {name}");
        }
    }
    Ok(())
}

/// Pinned = digest reference, or a tag after the last path segment
/// (so `localhost:5000/app` with no tag is unpinned, `app:1.2` is pinned).
pub(crate) fn image_is_pinned(image: &str) -> bool {
    crate::util::image_is_pinned(image)
}

pub(crate) async fn cmd_popeye(opts: &GlobalOpts) -> Result<()> {
    // Popeye-style sanitizer report. Default scope is all namespaces
    // (like popeye); -n narrows it.
    let client = connect(opts).await?;
    let ns = if opts.all_namespaces {
        None
    } else {
        opts.namespace.as_deref()
    };
    let pods = client.list(&Gvr::new("", "v1", "pods"), ns).await?;
    let mut issues: Vec<(String, String, String)> = Vec::new();
    let push =
        |issues: &mut Vec<(String, String, String)>, level: &str, object: &str, issue: String| {
            issues.push((level.into(), object.into(), issue));
        };
    for pod in &pods {
        let name = format!("{}/{}", obj_namespace(pod), obj_name(pod));
        let phase = pod
            .pointer("/status/phase")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if phase != "Running" && phase != "Succeeded" {
            push(&mut issues, "WARN", &name, format!("pod phase {phase}"));
        }
        // Completed/failed job pods: no probe/resource nagging.
        if matches!(phase, "Succeeded" | "Failed") {
            continue;
        }
        let pod_run_as = pod.pointer("/spec/securityContext/runAsUser");
        if let Some(containers) = pod.pointer("/spec/containers").and_then(|v| v.as_array()) {
            for container in containers {
                let cname = container.get("name").and_then(|v| v.as_str()).unwrap_or("");
                for (ptr, label) in [
                    ("/resources/requests/cpu", "no CPU request"),
                    ("/resources/requests/memory", "no memory request"),
                    ("/resources/limits/cpu", "no CPU limit"),
                    ("/resources/limits/memory", "no memory limit"),
                ] {
                    if container.pointer(ptr).is_none() {
                        let level = if label.contains("request") {
                            "WARN"
                        } else {
                            "INFO"
                        };
                        push(
                            &mut issues,
                            level,
                            &name,
                            format!("container {cname} has {label}"),
                        );
                    }
                }
                let image = container
                    .get("image")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !image_is_pinned(image) {
                    push(
                        &mut issues,
                        "WARN",
                        &name,
                        format!("container {cname} uses unpinned image {image}"),
                    );
                }
                if container.pointer("/livenessProbe").is_none() {
                    push(
                        &mut issues,
                        "INFO",
                        &name,
                        format!("container {cname} has no liveness probe"),
                    );
                }
                if container.pointer("/readinessProbe").is_none() {
                    push(
                        &mut issues,
                        "INFO",
                        &name,
                        format!("container {cname} has no readiness probe"),
                    );
                }
                let sc = container.pointer("/securityContext");
                if sc
                    .and_then(|s| s.get("privileged"))
                    .and_then(|v| v.as_bool())
                    == Some(true)
                {
                    push(
                        &mut issues,
                        "WARN",
                        &name,
                        format!("container {cname} is privileged"),
                    );
                }
                if sc
                    .and_then(|s| s.get("allowPrivilegeEscalation"))
                    .and_then(|v| v.as_bool())
                    == Some(true)
                {
                    push(
                        &mut issues,
                        "WARN",
                        &name,
                        format!("container {cname} allows privilege escalation"),
                    );
                }
                let run_as = sc.and_then(|s| s.get("runAsUser")).or(pod_run_as);
                if run_as.and_then(|v| v.as_i64()) == Some(0) {
                    push(
                        &mut issues,
                        "WARN",
                        &name,
                        format!("container {cname} runs as root (runAsUser: 0)"),
                    );
                }
            }
        }
        if let Some(statuses) = pod
            .pointer("/status/containerStatuses")
            .and_then(|v| v.as_array())
        {
            for status in statuses {
                let restarts = status
                    .get("restartCount")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                if restarts > 5 {
                    push(&mut issues, "WARN", &name, format!("{restarts} restarts"));
                }
            }
        }
    }
    // Unused ConfigMaps/Secrets (not referenced by any scanned pod).
    let mut used_cm: std::collections::HashSet<(String, String)> = Default::default();
    let mut used_secret: std::collections::HashSet<(String, String)> = Default::default();
    for pod in &pods {
        let pod_ns = obj_namespace(pod).to_string();
        let text = pod.to_string();
        // Reference scan over the pod spec JSON: configMap/secret refs
        // appear as "configMap":{"name":...}, "secretName":..., etc.
        for (needle, is_secret) in [
            ("\"configMap\":{\"name\":\"", false),
            ("\"configMapRef\":{\"name\":\"", false),
            ("\"configMapKeyRef\":{\"name\":\"", false),
            ("\"secret\":{\"secretName\":\"", true),
            ("\"secretRef\":{\"name\":\"", true),
            ("\"secretKeyRef\":{\"name\":\"", true),
            ("\"secretName\":\"", true),
        ] {
            let mut rest = text.as_str();
            while let Some(i) = rest.find(needle) {
                rest = &rest[i + needle.len()..];
                if let Some(end) = rest.find('"') {
                    let key = (pod_ns.clone(), rest[..end].to_string());
                    if is_secret {
                        used_secret.insert(key);
                    } else {
                        used_cm.insert(key);
                    }
                }
            }
        }
    }
    for (resource, used, kind) in [
        ("configmaps", &used_cm, "ConfigMap"),
        ("secrets", &used_secret, "Secret"),
    ] {
        if let Ok(objects) = client.list(&Gvr::new("", "v1", resource), ns).await {
            for obj in &objects {
                let key = (obj_namespace(obj).to_string(), obj_name(obj).to_string());
                let ty = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if ty.contains("service-account-token")
                    || obj_name(obj).starts_with("sh.helm.release.")
                {
                    continue;
                }
                if !used.contains(&key) {
                    push(
                        &mut issues,
                        "INFO",
                        &format!("{}/{}", key.0, key.1),
                        format!("{kind} is not used by any pod"),
                    );
                }
            }
        }
    }
    // Dangling Services: selector set but no endpoints.
    if let Ok(services) = client.list(&Gvr::new("", "v1", "services"), ns).await {
        for svc in &services {
            if svc.pointer("/spec/selector").is_none()
                || svc.pointer("/spec/clusterIP").and_then(|v| v.as_str()) == Some("None")
            {
                continue;
            }
            let endpoints = client
                .get(
                    &Gvr::new("", "v1", "endpoints"),
                    Some(obj_namespace(svc)),
                    obj_name(svc),
                )
                .await
                .ok();
            let has_addrs = endpoints
                .as_ref()
                .and_then(|ep| ep.get("subsets"))
                .and_then(|v| v.as_array())
                .map(|subsets| {
                    subsets.iter().any(|subset| {
                        subset
                            .get("addresses")
                            .and_then(|v| v.as_array())
                            .map(|a| !a.is_empty())
                            .unwrap_or(false)
                    })
                })
                .unwrap_or(false);
            if !has_addrs {
                push(
                    &mut issues,
                    "WARN",
                    &format!("{}/{}", obj_namespace(svc), obj_name(svc)),
                    "Service has no endpoints".into(),
                );
            }
        }
    }
    // WARN before INFO, then object/issue for stable output.
    issues.sort_by(|a, b| {
        let rank = |level: &str| if level == "WARN" { 0 } else { 1 };
        (rank(&a.0), &a.1, &a.2).cmp(&(rank(&b.0), &b.1, &b.2))
    });
    let warnings = issues
        .iter()
        .filter(|(level, _, _)| level == "WARN")
        .count();
    match opts.output.as_deref() {
        Some("json") => {
            let value: Vec<Value> = issues
                .iter()
                .map(|(level, object, issue)| {
                    json!({"level": level, "object": object, "issue": issue})
                })
                .collect();
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        Some("yaml") => {
            let value: Vec<Value> = issues
                .iter()
                .map(|(level, object, issue)| {
                    json!({"level": level, "object": object, "issue": issue})
                })
                .collect();
            print!("{}", crate::yaml::to_string(&value)?);
        }
        _ => {
            if issues.is_empty() {
                println!("No issues found. Cluster looks clean.");
                return Ok(());
            }
            let rows: Vec<Vec<String>> = issues
                .into_iter()
                .map(|(level, object, issue)| vec![level, object, issue])
                .collect();
            print_table(
                &["LEVEL".into(), "OBJECT".into(), "ISSUE".into()],
                &rows,
                opts.no_headers,
            );
        }
    }
    if warnings > 0 {
        // Non-zero exit so popeye can gate CI like the original.
        bail!("error: {warnings} warning(s) found");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stern_since_overflow_rejected() {
        assert_eq!(parse_stern_since("5m").unwrap(), 300);
        assert_eq!(parse_stern_since("90").unwrap(), 90);
        assert!(parse_stern_since("18446744073709551615d").is_err());
        assert!(parse_stern_since("banana").is_err());
        assert!(check_stern_match_count(MAX_STERN_STREAMS).is_ok());
        assert!(check_stern_match_count(MAX_STERN_STREAMS + 1).is_err());
    }

    #[test]
    fn image_pinning() {
        assert!(image_is_pinned("nginx:1.28"));
        assert!(image_is_pinned("localhost:5000/app:1.2"));
        assert!(image_is_pinned("app@sha256:abc123"));
        assert!(image_is_pinned("reg:5000/app@sha256:abc"));
        assert!(!image_is_pinned("nginx"));
        assert!(!image_is_pinned("nginx:latest"));
        assert!(!image_is_pinned("localhost:5000/app"));
        assert!(!image_is_pinned("reg:5000/app"));
    }
}
