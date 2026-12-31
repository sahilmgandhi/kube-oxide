// SPDX-License-Identifier: Apache-2.0
//! Extra tools: stern, tree, capacity, ctx/ns, popeye.

use super::*;
use crate::types as t;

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
    let _line_ok = |line: &str| {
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
    let pods = match opts.selector.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(sel) => {
            client
                .list_label_selector(&Gvr::new("", "v1", "pods"), ns, sel)
                .await?
        }
        None => client.list(&Gvr::new("", "v1", "pods"), ns).await?,
    };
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
    let matched = stern_matched(opts, &pods, &pod_re, &container_re);
    if matched.is_empty() {
        bail!("error: no pods match");
    }
    check_stern_match_count(matched.len())?;
    let stern = SternOpts {
        tail,
        since,
        timestamps,
        colors,
        reset,
        includes,
        excludes,
    };
    if follow {
        return stern_follow(opts, matched, stern).await;
    }
    stern_tail(&client, &matched, &stern).await
}

fn stern_matched(
    opts: &GlobalOpts,
    pods: &[Value],
    pod_re: &Option<regex::Regex>,
    container_re: &Option<regex::Regex>,
) -> Vec<(String, String, String)> {
    let mut matched: Vec<(String, String, String)> = Vec::new();
    for pod in pods {
        let name = obj_name(pod);
        let labels = labels_value(&crate::types::Pod::parse(pod).metadata);
        let selector_ok = opts
            .selector
            .as_deref()
            .map(|s| selector_matches(s, &labels))
            .unwrap_or(true);
        if !selector_ok || !pod_re.as_ref().map(|re| re.is_match(name)).unwrap_or(true) {
            continue;
        }
        let mut containers: Vec<String> = Vec::new();
        let pod_typed = t::Pod::parse(pod);
        for (cs, init) in [
            (&pod_typed.spec.containers, false),
            (&pod_typed.spec.init_containers, true),
        ] {
            if let Some(cs) = cs {
                for c in cs {
                    if init && c.restart_policy != Some("Always") {
                        continue;
                    }
                    if let Some(cname) = c.name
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
    matched
}

/// Log-stream options shared by stern follow/tail modes.
struct SternOpts {
    tail: u32,
    since: Option<u64>,
    timestamps: bool,
    colors: [&'static str; 6],
    reset: &'static str,
    includes: Vec<regex::Regex>,
    excludes: Vec<regex::Regex>,
}

async fn stern_follow(
    opts: &GlobalOpts,
    matched: Vec<(String, String, String)>,
    stern: SternOpts,
) -> Result<()> {
    let SternOpts {
        tail,
        since,
        timestamps,
        colors,
        reset,
        includes,
        excludes,
    } = stern;
    let _line_ok = |line: &str| {
        (includes.is_empty() || includes.iter().any(|re| re.is_match(line)))
            && !excludes.iter().any(|re| re.is_match(line))
    };

    // One connect (kubeconfig + exec plugin once), cloned
    // per stream — was a full reconnect per container.
    let base_client = connect(opts).await?;
    let mut handles = Vec::new();
    for (i, (pod_ns, name, container)) in matched.into_iter().enumerate() {
        let client = base_client.clone();
        let color = colors[i % colors.len()];
        let includes = includes.clone();
        let excludes = excludes.clone();
        handles.push(tokio::spawn(async move {
            match client
                .pod_logs_stream(
                    &pod_ns,
                    &name,
                    Some(&container),
                    Some(tail),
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
                        if (!includes.is_empty() && !includes.iter().any(|re| re.is_match(&line)))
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
    Ok(())
}

async fn stern_tail(
    client: &KubeClient,
    matched: &[(String, String, String)],
    stern: &SternOpts,
) -> Result<()> {
    let (tail, since, timestamps) = (stern.tail, stern.since, stern.timestamps);
    let (colors, reset) = (&stern.colors, stern.reset);
    let (includes, excludes) = (&stern.includes, &stern.excludes);
    let line_ok = |line: &str| {
        (includes.is_empty() || includes.iter().any(|re| re.is_match(line)))
            && !excludes.iter().any(|re| re.is_match(line))
    };

    let mut failures = 0;
    for (i, (pod_ns, name, container)) in matched.iter().enumerate() {
        let color = colors[i % colors.len()];
        let text = match client
            .pod_logs_ts(
                pod_ns,
                name,
                Some(container),
                Some(tail),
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
    let name = names
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: specify a resource name"))?;
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    print!("{}", tree_text(&client, &def, ns.as_deref(), &name).await?);
    Ok(())
}

/// Ownership tree rendered to a string (CLI prints it, MCP
/// returns it in-process). No color: callers that want color
/// are the CLI, and it colorizes via the same lines today
/// only when color_enabled() — preserved inside.
pub(crate) async fn tree_text(
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
) -> Result<String> {
    let ns = ns.map(str::to_string);
    let root = client.get(&def.gvr, ns.as_deref(), name).await?;
    // Collect candidates via discovery (EndpointSlice, CRDs, ...),
    // not a hardcoded kind list.
    let mut all: Vec<Value> = Vec::new();
    let discovered = client.discover().await.unwrap_or_default();
    let mut seen_gvr = std::collections::HashSet::new();
    let mut jobs: Vec<(Gvr, Option<String>, String)> = Vec::new();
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
        let list_ns = if namespaced { ns.clone() } else { None };
        jobs.push((gvr, list_ns, kind));
    }
    // Lists concurrently, folded in discovery order.
    let lists = futures::future::join_all(
        jobs.iter()
            .map(|(gvr, list_ns, _)| client.list(gvr, list_ns.as_deref())),
    )
    .await;
    for ((_, _, kind), objects) in jobs.iter().zip(lists) {
        if let Ok(objects) = objects {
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
    // Owner index once: uid -> child indices (was O(M x N)
    // KubeObject::parse scans per tree node).
    let mut children_of: std::collections::HashMap<String, Vec<usize>> = Default::default();
    for (i, child) in all.iter().enumerate() {
        if let Some(owners) = child
            .pointer("/metadata/ownerReferences")
            .and_then(Value::as_array)
        {
            for owner in owners {
                if let Some(uid) = owner.get("uid").and_then(Value::as_str) {
                    children_of.entry(uid.to_string()).or_default().push(i);
                }
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn print_tree(
        obj: &Value,
        all: &[Value],
        children_of: &std::collections::HashMap<String, Vec<usize>>,
        line_prefix: &str,
        child_prefix: &str,
        depth: usize,
        visited: &mut std::collections::HashSet<String>,
        out: &mut String,
    ) {
        let kind = obj
            .get("_kind")
            .and_then(Value::as_str)
            .or_else(|| obj.get("kind").and_then(Value::as_str))
            .unwrap_or("");
        if color_enabled() {
            out.push_str(&format!(
                "{line_prefix}\x1b[36m{}\x1b[0m/\x1b[1m{}\x1b[0m\n",
                crate::ui::clean_text(kind),
                crate::ui::clean_text(obj_name(obj))
            ));
        } else {
            out.push_str(&format!(
                "{line_prefix}{}/{}\n",
                crate::ui::clean_text(kind),
                crate::ui::clean_text(obj_name(obj))
            ));
        }
        if depth > 8 {
            return;
        }
        let uid = crate::resource::obj_meta_str(obj, "uid");
        if uid.is_empty() || !visited.insert(uid.to_string()) {
            return;
        }
        let children: Vec<&Value> = children_of
            .get(uid)
            .map(|idx| idx.iter().map(|&i| &all[i]).collect())
            .unwrap_or_default();
        for (i, child) in children.iter().enumerate() {
            let last = i + 1 == children.len();
            let branch = if last { "└── " } else { "├── " };
            let next_prefix = format!("{child_prefix}{}", if last { "    " } else { "│   " });
            print_tree(
                child,
                all,
                children_of,
                &format!("{child_prefix}{branch}"),
                &next_prefix,
                depth + 1,
                visited,
                out,
            );
        }
    }
    let mut root = root;
    if let Some(map) = root.as_object_mut() {
        map.insert("_kind".into(), json!(def.kind));
    }
    let mut out = String::new();
    print_tree(
        &root,
        &all,
        &children_of,
        "",
        "",
        0,
        &mut std::collections::HashSet::new(),
        &mut out,
    );
    Ok(out)
}

pub(crate) async fn cmd_capacity(opts: &GlobalOpts) -> Result<()> {
    // kube-capacity: requests/limits per node.
    let super::typed::TypedCommand::Capacity(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let pod_ns = if opts.all_namespaces {
        None
    } else {
        opts.namespace.as_deref()
    };
    let (rows, json_rows, pods, totals) = capacity_rows(&client, pod_ns, args.util).await?;
    capacity_output(opts, args, rows, json_rows, &pods, totals)?;
    Ok(())
}

/// Capacity rows + JSON rows (CLI prints, MCP returns JSON
/// in-process). Totals tuple matches capacity_output.
pub(crate) async fn capacity_rows(
    client: &KubeClient,
    pod_ns: Option<&str>,
    util_enabled: bool,
) -> Result<(
    Vec<Vec<String>>,
    Vec<Value>,
    Vec<Value>,
    (usize, f64, f64, f64, f64, f64, f64, f64, f64),
)> {
    let nodes = client.list(&Gvr::new("", "v1", "nodes"), None).await?;
    let pods = client.list(&Gvr::new("", "v1", "pods"), pod_ns).await?;
    let mut rows = Vec::new();
    let mut json_rows: Vec<Value> = Vec::new();
    let (mut t_pods, mut t_cpu_req, mut t_cpu_lim, mut t_mem_req, mut t_mem_lim) =
        (0usize, 0.0, 0.0, 0.0, 0.0);
    let (mut t_cpu_cap, mut t_mem_cap) = (0.0, 0.0);
    let (mut t_cpu_util, mut t_mem_util) = (0.0, 0.0);
    let util = if util_enabled {
        client.metrics("nodes", None).await
    } else {
        Default::default()
    };
    // Parse each pod once, grouped by node (was O(nodes x pods)).
    let by_node = capacity_pod_totals_by_node(&pods);
    for node in &nodes {
        let totals = by_node.get(obj_name(node)).copied().unwrap_or_default();
        let node_row = capacity_node_row(node, totals, &util, util_enabled);
        t_pods += node_row.pods;
        t_cpu_req += node_row.cpu_req;
        t_cpu_lim += node_row.cpu_lim;
        t_mem_req += node_row.mem_req;
        t_mem_lim += node_row.mem_lim;
        t_cpu_cap += node_row.cpu_cap;
        t_mem_cap += node_row.mem_cap;
        t_cpu_util += node_row.cpu_util;
        t_mem_util += node_row.mem_util;
        json_rows.push(node_row.json_row);
        rows.push(node_row.row);
    }
    let mut total_json = json!({
        "node": "*", "pods": t_pods,
        "cpuRequestsMillis": t_cpu_req, "cpuLimitsMillis": t_cpu_lim,
        "memoryRequestsBytes": t_mem_req, "memoryLimitsBytes": t_mem_lim,
        "cpuAllocatableMillis": t_cpu_cap, "memoryAllocatableBytes": t_mem_cap,
    });
    if util_enabled {
        total_json["cpuUtilMillis"] = json!(t_cpu_util);
        total_json["memoryUtilBytes"] = json!(t_mem_util);
    }
    json_rows.push(total_json);
    Ok((
        rows,
        json_rows,
        pods,
        (
            t_pods, t_cpu_req, t_cpu_lim, t_mem_req, t_mem_lim, t_cpu_cap, t_mem_cap, t_cpu_util,
            t_mem_util,
        ),
    ))
}

struct CapacityNodeRow {
    row: Vec<String>,
    json_row: Value,
    pods: usize,
    cpu_req: f64,
    cpu_lim: f64,
    mem_req: f64,
    mem_lim: f64,
    cpu_cap: f64,
    mem_cap: f64,
    cpu_util: f64,
    mem_util: f64,
}

fn capacity_node_row(
    node: &Value,
    totals: (usize, f64, f64, f64, f64),
    util: &std::collections::HashMap<String, (String, String)>,
    util_enabled: bool,
) -> CapacityNodeRow {
    let (mut node_cpu_util, mut node_mem_util) = (0.0, 0.0);
    let name = obj_name(node);
    let quantity = |v: Option<&t::QuantityValue>| match v {
        Some(t::QuantityValue::Text(text)) => text.clone(),
        Some(t::QuantityValue::Other(Value::Number(n))) => n.to_string(),
        _ => "0".to_string(),
    };
    let node_typed = t::Node::parse(node);
    let node_quantity = |key: &str| {
        node_typed
            .status
            .allocatable
            .as_ref()
            .and_then(|m| m.get(key))
            .or_else(|| node_typed.status.capacity.as_ref().and_then(|m| m.get(key)))
    };
    let cpu_cap = crate::util::parse_cpu_millis(&quantity(node_quantity("cpu")));
    let mem_cap = crate::util::parse_memory_bytes(&quantity(node_quantity("memory")));
    let (pod_count, cpu_req, cpu_lim, mem_req, mem_lim) = totals;
    let pct = |used: f64, cap: f64| {
        if cap > 0.0 {
            format!("{:.0}%", used / cap * 100.0)
        } else {
            "-".into()
        }
    };
    let mut json_row = json!({
        "node": name, "pods": pod_count,
        "cpuRequestsMillis": cpu_req, "cpuLimitsMillis": cpu_lim,
        "memoryRequestsBytes": mem_req, "memoryLimitsBytes": mem_lim,
        "cpuAllocatableMillis": cpu_cap, "memoryAllocatableBytes": mem_cap,
    });
    if util_enabled {
        match util.get(name) {
            Some((cpu, mem)) => {
                let cpu_util = crate::util::parse_cpu_millis(cpu);
                let mem_util = crate::util::parse_memory_bytes(mem);
                node_cpu_util = cpu_util;
                node_mem_util = mem_util;
                json_row["cpuUtilMillis"] = json!(cpu_util);
                json_row["memoryUtilBytes"] = json!(mem_util);
            }
            None => {
                json_row["cpuUtilMillis"] = Value::Null;
                json_row["memoryUtilBytes"] = Value::Null;
            }
        }
    }
    let mut row = vec![
        name.to_string(),
        pod_count.to_string(),
        format!("{:.0}m/{}", cpu_req, pct(cpu_req, cpu_cap)),
        format!("{:.0}m/{}", cpu_lim, pct(cpu_lim, cpu_cap)),
        format!("{:.0}Mi/{}", mem_req / 1048576.0, pct(mem_req, mem_cap)),
        format!("{:.0}Mi/{}", mem_lim / 1048576.0, pct(mem_lim, mem_cap)),
    ];
    if util_enabled {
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
    CapacityNodeRow {
        row,
        json_row,
        pods: pod_count,
        cpu_req,
        cpu_lim,
        mem_req,
        mem_lim,
        cpu_cap,
        mem_cap,
        cpu_util: node_cpu_util,
        mem_util: node_mem_util,
    }
}

fn capacity_output(
    opts: &GlobalOpts,
    args: &super::typed::CapacityArgs,
    mut rows: Vec<Vec<String>>,
    json_rows: Vec<Value>,
    pods: &[Value],
    totals: (usize, f64, f64, f64, f64, f64, f64, f64, f64),
) -> Result<()> {
    let (
        t_pods,
        t_cpu_req,
        t_cpu_lim,
        t_mem_req,
        t_mem_lim,
        t_cpu_cap,
        t_mem_cap,
        t_cpu_util,
        t_mem_util,
    ) = totals;
    let pct = |used: f64, cap: f64| {
        if cap > 0.0 {
            format!("{:.0}%", used / cap * 100.0)
        } else {
            "-".into()
        }
    };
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
        total_row.push(format!("{:.0}m/{}", t_cpu_util, pct(t_cpu_util, t_cpu_cap)));
        total_row.push(format!(
            "{:.0}Mi/{}",
            t_mem_util / 1048576.0,
            pct(t_mem_util, t_mem_cap)
        ));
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
        for pod in pods {
            let pod_typed = t::Pod::parse(pod);
            if matches!(pod_typed.status.phase, Some("Succeeded" | "Failed")) {
                continue;
            }
            pod_rows.push(vec![
                pod_typed.spec.node_name.unwrap_or("<none>").into(),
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

fn capacity_pod_totals_by_node(
    pods: &[Value],
) -> std::collections::HashMap<String, (usize, f64, f64, f64, f64)> {
    let quantity = |v: Option<&t::QuantityValue>| match v {
        Some(t::QuantityValue::Text(text)) => text.clone(),
        Some(t::QuantityValue::Other(Value::Number(n))) => n.to_string(),
        _ => "0".to_string(),
    };
    let mut by_node: std::collections::HashMap<String, (usize, f64, f64, f64, f64)> =
        Default::default();
    for pod in pods {
        let pod_typed = t::Pod::parse(pod);
        let Some(name) = pod_typed.spec.node_name else {
            continue;
        };
        // Terminal pods hold no node capacity.
        if matches!(pod_typed.status.phase, Some("Succeeded" | "Failed")) {
            continue;
        }
        let (pod_count, cpu_req, cpu_lim, mem_req, mem_lim) =
            by_node.entry(name.to_string()).or_default();
        *pod_count += 1;
        // Effective: max(app+sidecars, largest one-shot init +
        // sidecars) + overhead. Native sidecars (initContainers
        // with restartPolicy: Always) run alongside app containers.
        let sum = |limits: bool, key: &str, parse: fn(&str) -> f64| -> f64 {
            let quantity_of = |c: &t::Container| {
                let resources = c.resources.as_ref();
                let value = if limits {
                    resources.and_then(|r| r.limit_quantity(key))
                } else {
                    resources.and_then(|r| r.request_quantity(key))
                };
                parse(&quantity(value))
            };
            let app: f64 = pod_typed
                .spec
                .containers
                .as_ref()
                .map(|cs| cs.iter().map(quantity_of).sum())
                .unwrap_or(0.0);
            let (mut sidecar, mut init) = (0.0f64, 0.0f64);
            if let Some(cs) = &pod_typed.spec.init_containers {
                for c in cs {
                    let v = quantity_of(c);
                    if c.restart_policy == Some("Always") {
                        sidecar += v;
                    } else {
                        init = init.max(v);
                    }
                }
            }
            (app + sidecar).max(init + sidecar)
        };
        let overhead = |key: &str| pod_typed.spec.overhead.as_ref().and_then(|m| m.get(key));
        *cpu_req += sum(false, "cpu", crate::util::parse_cpu_millis)
            + crate::util::parse_cpu_millis(&quantity(overhead("cpu")));
        *cpu_lim += sum(true, "cpu", crate::util::parse_cpu_millis);
        *mem_req += sum(false, "memory", crate::util::parse_memory_bytes)
            + crate::util::parse_memory_bytes(&quantity(overhead("memory")));
        *mem_lim += sum(true, "memory", crate::util::parse_memory_bytes);
    }
    by_node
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
        return cmd_ns(opts, &positional, &delete, unset, current_flag).await;
    }

    // ctx mode
    if cmd_ctx_delete_unset(opts, &delete, unset)? {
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
    if !positional.is_empty() {
        return cmd_ctx_switch(opts, &positional, &contexts, &current);
    }
    for entry in &contexts {
        let raw_name = config_entry_name(entry).unwrap_or_default();
        // Kubeconfig-controlled: strip terminal escapes/bidi.
        let name = crate::ui::clean_text(&raw_name);
        if Some(raw_name.as_str()) == current.as_deref() {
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

async fn cmd_ns(
    opts: &GlobalOpts,
    positional: &[String],
    _delete: &[String],
    unset: bool,
    current_flag: bool,
) -> Result<()> {
    let (contexts, current) = merged_contexts(opts)?;
    let current = current.ok_or_else(|| anyhow::anyhow!("error: no current-context set"))?;
    let current_ns = contexts
        .iter()
        .find(|c| config_entry_name(c).as_deref() == Some(current.as_str()))
        .and_then(|c| crate::types::KubeconfigContext::parse(c).context)
        .and_then(|b| b.namespace);
    // Write namespace into the file that holds the current context.
    let set_namespace = |ns: Option<&str>| -> Result<()> {
        for path in crate::util::kubeconfig_paths(opts.kubeconfig.as_deref()) {
            let mut config = load_kubeconfig(&path)?;
            let mut found = false;
            if let Some(entries) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                for entry in entries.iter_mut() {
                    if config_entry_name(entry).as_deref() == Some(current.as_str()) {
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
    Ok(())
}

fn cmd_ctx_delete_unset(opts: &GlobalOpts, delete: &[String], unset: bool) -> Result<bool> {
    if !delete.is_empty() {
        for name in delete {
            let mut removed = false;
            for path in crate::util::kubeconfig_paths(opts.kubeconfig.as_deref()) {
                let mut config = load_kubeconfig(&path)?;
                let mut changed = false;
                if let Some(entries) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                    let before = entries.len();
                    entries.retain(|c| config_entry_name(c).as_deref() != Some(name.as_str()));
                    changed = entries.len() != before;
                }
                if changed {
                    removed = true;
                    if crate::types::Kubeconfig::parse(&config)
                        .current_context
                        .as_deref()
                        == Some(name.as_str())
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
        return Ok(true);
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
        return Ok(true);
    }
    Ok(false)
}

fn cmd_ctx_switch(
    opts: &GlobalOpts,
    positional: &[String],
    contexts: &[Value],
    current: &Option<String>,
) -> Result<()> {
    if let Some(arg) = positional.first() {
        // Rename: ctx new=old
        if let Some((new, old)) = arg.split_once('=') {
            if new.is_empty() || old.is_empty() {
                bail!("error: you must specify the old and new context names");
            }
            if contexts
                .iter()
                .any(|c| config_entry_name(c).as_deref() == Some(new))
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
                        if config_entry_name(entry).as_deref() == Some(old) {
                            entry["name"] = Value::String(new.to_string());
                            changed = true;
                        }
                    }
                }
                if changed {
                    renamed = true;
                    if crate::types::Kubeconfig::parse(&config)
                        .current_context
                        .as_deref()
                        == Some(old)
                    {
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
            .any(|c| config_entry_name(c).as_deref() == Some(target.as_str()))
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
    for pod in &pods {
        popeye_pod_issues(pod, &mut issues);
    }
    // Unused ConfigMaps/Secrets (not referenced by any scanned pod).
    popeye_unused(&client, ns, &pods, &mut issues).await;
    popeye_services(&client, ns, &mut issues).await;
    popeye_report(opts, std::mem::take(&mut issues))?;
    Ok(())
}

fn popeye_report(opts: &GlobalOpts, mut issues: Vec<(String, String, String)>) -> Result<()> {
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
        Some(o @ ("yaml" | "kyaml")) => {
            let value: Vec<Value> = issues
                .iter()
                .map(|(level, object, issue)| {
                    json!({"level": level, "object": object, "issue": issue})
                })
                .collect();
            print!("{}", crate::yaml::to_output(o, &value)?);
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

fn popeye_pod_issues(pod: &Value, issues: &mut Vec<(String, String, String)>) {
    let push =
        |issues: &mut Vec<(String, String, String)>, level: &str, object: &str, issue: String| {
            issues.push((level.into(), object.into(), issue));
        };

    let name = format!("{}/{}", obj_namespace(pod), obj_name(pod));
    let pod_typed = t::Pod::parse(pod);
    let phase = pod_typed.status.phase.unwrap_or("");
    if phase != "Running" && phase != "Succeeded" {
        push(issues, "WARN", &name, format!("pod phase {phase}"));
    }
    // Completed/failed job pods: no probe/resource nagging.
    if matches!(phase, "Succeeded" | "Failed") {
        return;
    }
    let pod_run_as = pod_typed
        .spec
        .security_context
        .as_ref()
        .and_then(|sc| sc.run_as_user);
    popeye_container_issues(&pod_typed, &name, pod_run_as, issues);
    for status in &pod_typed.status.container_statuses {
        let restarts = status.restart_count.unwrap_or(0);
        if restarts > 5 {
            push(issues, "WARN", &name, format!("{restarts} restarts"));
        }
    }
}

fn popeye_container_issues(
    pod_typed: &t::Pod,
    name: &str,
    pod_run_as: Option<Option<i64>>,
    issues: &mut Vec<(String, String, String)>,
) {
    let push =
        |issues: &mut Vec<(String, String, String)>, level: &str, object: &str, issue: String| {
            issues.push((level.into(), object.into(), issue));
        };
    if let Some(containers) = &pod_typed.spec.containers {
        for container in containers {
            let cname = container.name.unwrap_or("");
            let resources = container.resources.as_ref();
            for (present, label) in [
                (
                    resources.is_some_and(|r| r.has_request("cpu")),
                    "no CPU request",
                ),
                (
                    resources.is_some_and(|r| r.has_request("memory")),
                    "no memory request",
                ),
                (
                    resources.is_some_and(|r| r.has_limit("cpu")),
                    "no CPU limit",
                ),
                (
                    resources.is_some_and(|r| r.has_limit("memory")),
                    "no memory limit",
                ),
            ] {
                if !present {
                    let level = if label.contains("request") {
                        "WARN"
                    } else {
                        "INFO"
                    };
                    push(
                        issues,
                        level,
                        name,
                        format!("container {cname} has {label}"),
                    );
                }
            }
            let image = container.image.unwrap_or("");
            if !image_is_pinned(image) {
                push(
                    issues,
                    "WARN",
                    name,
                    format!("container {cname} uses unpinned image {image}"),
                );
            }
            if container.liveness_probe.is_none() {
                push(
                    issues,
                    "INFO",
                    name,
                    format!("container {cname} has no liveness probe"),
                );
            }
            if container.readiness_probe.is_none() {
                push(
                    issues,
                    "INFO",
                    name,
                    format!("container {cname} has no readiness probe"),
                );
            }
            let sc = container.security_context.as_ref();
            if sc.and_then(|s| s.privileged) == Some(true) {
                push(
                    issues,
                    "WARN",
                    name,
                    format!("container {cname} is privileged"),
                );
            }
            if sc.and_then(|s| s.allow_privilege_escalation) == Some(true) {
                push(
                    issues,
                    "WARN",
                    name,
                    format!("container {cname} allows privilege escalation"),
                );
            }
            // Present-but-null container runAsUser
            // overrides the pod-level value (old pointer
            // `Some(Null).or(pod)` chain).
            let run_as = sc.and_then(|s| s.run_as_user).or(pod_run_as).flatten();
            if run_as == Some(0) {
                push(
                    issues,
                    "WARN",
                    name,
                    format!("container {cname} runs as root (runAsUser: 0)"),
                );
            }
        }
    }
}

async fn popeye_unused(
    client: &KubeClient,
    ns: Option<&str>,
    pods: &[Value],
    issues: &mut Vec<(String, String, String)>,
) {
    let push =
        |issues: &mut Vec<(String, String, String)>, level: &str, object: &str, issue: String| {
            issues.push((level.into(), object.into(), issue));
        };

    let mut used_cm: std::collections::HashSet<(String, String)> = Default::default();
    let mut used_secret: std::collections::HashSet<(String, String)> = Default::default();
    fn scan_refs(
        v: &Value,
        ns: &str,
        cm: &mut std::collections::HashSet<(String, String)>,
        sec: &mut std::collections::HashSet<(String, String)>,
    ) {
        match v {
            Value::Object(map) => {
                for (k, val) in map {
                    let target = match k.as_str() {
                        "configMap" | "configMapRef" | "configMapKeyRef" => Some(&mut *cm),
                        "secretRef" | "secretKeyRef" => Some(&mut *sec),
                        _ => None,
                    };
                    if let Some(set) = target
                        && let Some(name) = val.get("name").and_then(|n| n.as_str())
                    {
                        set.insert((ns.to_string(), name.to_string()));
                    }
                    if k == "secretName"
                        && let Some(name) = val.as_str()
                    {
                        sec.insert((ns.to_string(), name.to_string()));
                    }
                    if k == "secret"
                        && let Some(name) = val.get("secretName").and_then(|n| n.as_str())
                    {
                        sec.insert((ns.to_string(), name.to_string()));
                    }
                    scan_refs(val, ns, cm, sec);
                }
            }
            Value::Array(items) => {
                for item in items {
                    scan_refs(item, ns, cm, sec);
                }
            }
            _ => {}
        }
    }
    for pod in pods {
        scan_refs(pod, obj_namespace(pod), &mut used_cm, &mut used_secret);
    }
    for (resource, used, kind) in [
        ("configmaps", &used_cm, "ConfigMap"),
        ("secrets", &used_secret, "Secret"),
    ] {
        // ConfigMaps: metadata only (no data on wire).
        // Secrets keep full list: type filter needs `type`.
        let listed = if resource == "configmaps" {
            client
                .list_metadata(&Gvr::new("", "v1", resource), ns)
                .await
        } else {
            client.list(&Gvr::new("", "v1", resource), ns).await
        };
        if let Ok(objects) = listed {
            for obj in &objects {
                let key = (obj_namespace(obj).to_string(), obj_name(obj).to_string());
                let ty = t::Secret::parse(obj).type_.unwrap_or("");
                if ty.contains("service-account-token")
                    || obj_name(obj).starts_with("sh.helm.release.")
                {
                    continue;
                }
                if !used.contains(&key) {
                    push(
                        issues,
                        "INFO",
                        &format!("{}/{}", key.0, key.1),
                        format!("{kind} is not used by any pod"),
                    );
                }
            }
        }
    }
}

async fn popeye_services(
    client: &KubeClient,
    ns: Option<&str>,
    issues: &mut Vec<(String, String, String)>,
) {
    let push =
        |issues: &mut Vec<(String, String, String)>, level: &str, object: &str, issue: String| {
            issues.push((level.into(), object.into(), issue));
        };

    // Dangling Services: selector set but no endpoints.
    // One endpoints list, not a GET per Service (audit 1.3).
    let endpoints_by_key: std::collections::HashMap<(String, String), bool> = client
        .list(&Gvr::new("", "v1", "endpoints"), ns)
        .await
        .unwrap_or_default()
        .iter()
        .map(|ep| {
            let has = t::Endpoints::parse(ep)
                .subsets
                .map(|subsets| {
                    subsets.iter().any(|subset| {
                        subset
                            .addresses
                            .as_ref()
                            .map(|a| !a.is_empty())
                            .unwrap_or(false)
                    })
                })
                .unwrap_or(false);
            (
                (obj_namespace(ep).to_string(), obj_name(ep).to_string()),
                has,
            )
        })
        .collect();
    if let Ok(services) = client.list(&Gvr::new("", "v1", "services"), ns).await {
        for svc in &services {
            let svc_typed = t::Service::parse(svc);
            if svc_typed.spec.selector.is_none() || svc_typed.spec.cluster_ip == Some("None") {
                continue;
            }
            let has_addrs = endpoints_by_key
                .get(&(obj_namespace(svc).to_string(), obj_name(svc).to_string()))
                .copied()
                .unwrap_or(false);
            if !has_addrs {
                push(
                    issues,
                    "WARN",
                    &format!("{}/{}", obj_namespace(svc), obj_name(svc)),
                    "Service has no endpoints".into(),
                );
            }
        }
    }
    // WARN before INFO, then object/issue for stable output.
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
