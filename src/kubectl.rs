// SPDX-License-Identifier: Apache-2.0
//! kubectl port: `kubectl-oxide` binary and `ko kubectl`.
//!
//! Parity tracked in KUBECTL_PARITY.md; differential-tested against
//! real kubectl on the envtest cluster. Shares the resource registry
//! and dynamic client with the TUI.

use anyhow::{Result, bail};
use clap::Parser;
use serde_json::{Value, json};

use crate::cli::Cli;
use crate::client::KubeClient;
use crate::resource::{
    Gvr, Resolved, ResourceDef, columns_for, now_unix, obj_name, obj_namespace, registry, resolve,
    row_for,
};

#[derive(Default, Debug)]
pub struct GlobalOpts {
    pub namespace: Option<String>,
    pub all_namespaces: bool,
    pub output: Option<String>,
    pub selector: Option<String>,
    pub field_selector: Option<String>,
    pub sort_by: Option<String>,
    pub show_labels: bool,
    pub no_headers: bool,
    pub watch: bool,
    pub filename: Vec<String>,
    pub dry_run: Option<String>,
    pub context: Option<String>,
    pub kubeconfig: Option<String>,
    pub cluster: Option<String>,
    pub user: Option<String>,
    pub impersonate: Option<String>,
    pub impersonate_groups: Vec<String>,
    pub token: Option<String>,
    pub insecure: bool,
    pub server: Option<String>,
    pub rest: Vec<String>,
}

/// Split kubectl-style args into global options and positionals.
/// Flags may appear anywhere, like kubectl.
pub fn parse_args(args: &[String]) -> Result<GlobalOpts> {
    let mut opts = GlobalOpts::default();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let (flag, inline_val) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with('-') => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut take = |opts: &GlobalOpts| -> Result<String> {
            let _ = opts;
            if let Some(v) = &inline_val {
                return Ok(v.clone());
            }
            i += 1;
            args.get(i)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("flag {flag} needs a value"))
        };
        match flag.as_str() {
            "-n" | "--namespace" => opts.namespace = Some(take(&opts)?),
            "-A" | "--all-namespaces" => opts.all_namespaces = true,
            "-o" | "--output" => opts.output = Some(take(&opts)?),
            "-l" | "--selector" => opts.selector = Some(take(&opts)?),
            "--field-selector" => opts.field_selector = Some(take(&opts)?),
            "--sort-by" => opts.sort_by = Some(take(&opts)?),
            "--show-labels" => opts.show_labels = true,
            "--no-headers" => opts.no_headers = true,
            "-w" | "--watch" | "--watch-only" => opts.watch = true,
            "-f" | "--filename" => opts.filename.push(take(&opts)?),
            "--dry-run" => {
                opts.dry_run = Some(inline_val.clone().unwrap_or_else(|| "client".into()))
            }
            "--context" => opts.context = Some(take(&opts)?),
            "--kubeconfig" => opts.kubeconfig = Some(take(&opts)?),
            "--cluster" => opts.cluster = Some(take(&opts)?),
            "--user" => opts.user = Some(take(&opts)?),
            "--as" => opts.impersonate = Some(take(&opts)?),
            "--as-group" => opts.impersonate_groups.push(take(&opts)?),
            "--token" => opts.token = Some(take(&opts)?),
            "--server" | "-s" => opts.server = Some(take(&opts)?),
            "--insecure-skip-tls-verify" => opts.insecure = true,
            "--" => {
                opts.rest.extend_from_slice(&args[i + 1..]);
                break;
            }
            _ if flag.starts_with('-') && flag.len() > 1 => {
                // Combined short flags like -Aw, or unknown: keep for
                // the subcommand parser to judge.
                opts.rest.push(arg.clone());
            }
            _ => opts.rest.push(arg.clone()),
        }
        i += 1;
    }
    Ok(opts)
}

fn make_cli(opts: &GlobalOpts) -> Cli {
    let mut cli = Cli::parse_from(["kube-oxide"]);
    cli.namespace = opts.namespace.clone();
    cli.all_namespaces = opts.all_namespaces;
    cli.context = opts.context.clone();
    cli.kubeconfig = opts.kubeconfig.clone();
    cli.cluster = opts.cluster.clone();
    cli.user = opts.user.clone();
    cli.impersonate = opts.impersonate.clone();
    cli.impersonate_group = opts.impersonate_groups.clone();
    cli.token = opts.token.clone();
    cli.insecure_skip_tls_verify = opts.insecure;
    cli
}

async fn connect(opts: &GlobalOpts) -> Result<KubeClient> {
    if let Some(server) = &opts.server {
        return KubeClient::from_url(server, opts.namespace.as_deref().unwrap_or("default"));
    }
    KubeClient::connect(&make_cli(opts)).await
}

async fn resolve_def(client: &KubeClient, resource: &str) -> Result<ResourceDef> {
    match resolve(resource, &[]) {
        Some(Resolved::Resource(def)) => Ok(def),
        Some(Resolved::Dynamic(gvr)) => Ok(ResourceDef {
            kind: gvr.resource.clone(),
            namespaced: true,
            aliases: &[],
            gvr,
        }),
        _ => {
            // Discovery fallback for CRDs and full names.
            let discovered = client.discover().await.unwrap_or_default();
            for (gvr, namespaced, kind) in discovered {
                if gvr.resource == resource || kind.eq_ignore_ascii_case(resource) {
                    return Ok(ResourceDef {
                        kind,
                        namespaced,
                        aliases: &[],
                        gvr,
                    });
                }
            }
            bail!("error: the server doesn't have a resource type \"{resource}\"")
        }
    }
}

fn scope_ns<'a>(opts: &'a GlobalOpts, def: &ResourceDef) -> Option<&'a str> {
    if !def.namespaced || opts.all_namespaces {
        None
    } else {
        Some(opts.namespace.as_deref().unwrap_or("default"))
    }
}

/// Label selector match: k=v, k!=v, k, !k, k in (a,b), comma = AND.
pub fn selector_matches(selector: &str, labels: &Value) -> bool {
    let get = |k: &str| labels.get(k).and_then(|v| v.as_str());
    // Split on commas not inside parentheses.
    let mut parts = Vec::new();
    let mut depth = 0;
    let mut cur = String::new();
    for c in selector.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(cur.clone());
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        parts.push(cur);
    }
    parts.iter().all(|part| {
        let part = part.trim();
        if let Some((k, rest)) = part.split_once(" in ") {
            let vals: Vec<&str> = rest
                .trim()
                .trim_start_matches('(')
                .trim_end_matches(')')
                .split(',')
                .map(|s| s.trim())
                .collect();
            return get(k.trim()).map(|v| vals.contains(&v)).unwrap_or(false);
        }
        if let Some((k, rest)) = part.split_once(" notin ") {
            let vals: Vec<&str> = rest
                .trim()
                .trim_start_matches('(')
                .trim_end_matches(')')
                .split(',')
                .map(|s| s.trim())
                .collect();
            return get(k.trim()).map(|v| !vals.contains(&v)).unwrap_or(true);
        }
        if let Some((k, v)) = part.split_once("!=") {
            return get(k.trim()) != Some(v.trim());
        }
        if let Some((k, v)) = part.split_once("==").or_else(|| part.split_once('=')) {
            return get(k.trim()) == Some(v.trim());
        }
        if let Some(k) = part.strip_prefix('!') {
            return get(k.trim()).is_none();
        }
        get(part).is_some()
    })
}

fn field_matches(selector: &str, obj: &Value) -> bool {
    selector.split(',').all(|part| {
        let part = part.trim();
        let (k, v, neg) = if let Some((k, v)) = part.split_once("!=") {
            (k, v, true)
        } else if let Some((k, v)) = part.split_once('=') {
            (k, v, false)
        } else {
            return true;
        };
        let actual = match k.trim() {
            "metadata.name" => obj_name(obj).to_string(),
            "metadata.namespace" => obj_namespace(obj).to_string(),
            "status.phase" => obj
                .pointer("/status/phase")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            "spec.nodeName" => obj
                .pointer("/spec/nodeName")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            _ => String::new(),
        };
        (actual == v.trim()) != neg
    })
}

fn filter_objects(opts: &GlobalOpts, objects: Vec<Value>) -> Vec<Value> {
    objects
        .into_iter()
        .filter(|obj| {
            if let Some(sel) = &opts.selector {
                let labels = obj
                    .pointer("/metadata/labels")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if !selector_matches(sel, &labels) {
                    return false;
                }
            }
            if let Some(fs) = &opts.field_selector
                && !field_matches(fs, obj)
            {
                return false;
            }
            true
        })
        .collect()
}

fn sort_objects(opts: &GlobalOpts, objects: &mut [Value]) {
    if let Some(sort_by) = &opts.sort_by {
        let path = sort_by.trim_start_matches('.').replace('.', "/");
        objects.sort_by(|a, b| {
            let av = a
                .pointer(&format!("/{path}"))
                .cloned()
                .unwrap_or(Value::Null);
            let bv = b
                .pointer(&format!("/{path}"))
                .cloned()
                .unwrap_or(Value::Null);
            av.to_string().cmp(&bv.to_string())
        });
    } else {
        objects
            .sort_by(|a, b| (obj_namespace(a), obj_name(a)).cmp(&(obj_namespace(b), obj_name(b))));
    }
}

fn print_table(headers: &[String], rows: &[Vec<String>], no_headers: bool) {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.len()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(cell.chars().count());
            }
        }
    }
    let render = |cells: &[String]| {
        let mut line = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i + 1 == cells.len() {
                line.push_str(cell);
            } else {
                line.push_str(&format!("{:<width$}   ", cell, width = widths[i]));
            }
        }
        println!("{}", line.trim_end());
    };
    if !no_headers {
        render(headers);
    }
    for row in rows {
        render(row);
    }
}

fn labels_string(obj: &Value) -> String {
    match obj.pointer("/metadata/labels").and_then(|v| v.as_object()) {
        Some(map) if !map.is_empty() => map
            .iter()
            .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
            .collect::<Vec<_>>()
            .join(","),
        _ => "<none>".into(),
    }
}

/// Minimal jsonpath: {.metadata.name}, {.items[*].metadata.name},
/// {.status.conditions[?(@.type=="Ready")].status}
pub fn jsonpath(expr: &str, value: &Value) -> Vec<String> {
    let expr = expr.trim().trim_start_matches('{').trim_end_matches('}');
    let mut current: Vec<Value> = vec![value.clone()];
    for segment in expr.split('.').filter(|s| !s.is_empty()) {
        let mut next = Vec::new();
        if let Some((field, bracket)) = segment.split_once('[') {
            let bracket = bracket.trim_end_matches(']');
            for item in &current {
                let base = if field.is_empty() {
                    item.clone()
                } else {
                    item.get(field).cloned().unwrap_or(Value::Null)
                };
                if bracket == "*" {
                    if let Some(arr) = base.as_array() {
                        next.extend(arr.iter().cloned());
                    }
                } else if let Some(filter) = bracket.strip_prefix("?(@.") {
                    // type=="Ready") form
                    if let Some((key, want)) = filter.split_once("==") {
                        let want = want
                            .trim_end_matches(')')
                            .trim_matches('"')
                            .trim_matches('\'');
                        if let Some(arr) = base.as_array() {
                            for entry in arr {
                                if entry.get(key).and_then(|v| v.as_str()) == Some(want) {
                                    next.push(entry.clone());
                                }
                            }
                        }
                    }
                } else if let Ok(idx) = bracket.parse::<usize>()
                    && let Some(arr) = base.as_array()
                    && let Some(v) = arr.get(idx)
                {
                    next.push(v.clone());
                }
            }
        } else {
            for item in &current {
                if let Some(v) = item.get(segment) {
                    next.push(v.clone());
                }
            }
        }
        current = next;
    }
    current
        .iter()
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .collect()
}

fn list_value(def: &ResourceDef, objects: &[Value]) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "List",
        "items": objects,
        "metadata": {"resourceVersion": ""},
        "_def": def.gvr.resource,
    })
}

fn print_objects(
    opts: &GlobalOpts,
    def: &ResourceDef,
    objects: &[Value],
    single: bool,
) -> Result<()> {
    let output = opts.output.as_deref().unwrap_or("");
    match output {
        "json" => {
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                let mut list = list_value(def, objects);
                list.as_object_mut().map(|m| m.remove("_def"));
                list
            };
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        "yaml" => {
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                let mut list = list_value(def, objects);
                list.as_object_mut().map(|m| m.remove("_def"));
                list
            };
            print!("{}", serde_yaml_ng::to_string(&value)?);
        }
        "name" => {
            for obj in objects {
                println!(
                    "{}/{}",
                    def.gvr.resource.trim_end_matches('s'),
                    obj_name(obj)
                );
            }
        }
        "wide" | "" => {
            let all_ns = opts.all_namespaces && def.namespaced;
            let mut cols: Vec<String> = columns_for(def, all_ns)
                .iter()
                .filter(|c| **c != "CPU" && **c != "MEM")
                .map(|c| c.to_string())
                .collect();
            if output == "wide" {
                match def.gvr.resource.as_str() {
                    "pods" => cols.extend([
                        "IP".into(),
                        "NODE".into(),
                        "NOMINATED NODE".into(),
                        "READINESS GATES".into(),
                    ]),
                    "nodes" => cols.extend(["INTERNAL-IP".into(), "OS-IMAGE".into()]),
                    "services" => cols.push("SELECTOR".into()),
                    _ => {}
                }
            }
            if opts.show_labels {
                cols.push("LABELS".into());
            }
            let now = now_unix();
            let full_cols = columns_for(def, all_ns);
            let rows: Vec<Vec<String>> = objects
                .iter()
                .map(|obj| {
                    let full = row_for(def, obj, all_ns, now);
                    let row: Vec<String> = cols
                        .iter()
                        .map(|col| match col.as_str() {
                            "IP" => obj
                                .pointer("/status/podIP")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "NODE" => obj
                                .pointer("/spec/nodeName")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "INTERNAL-IP" => obj
                                .pointer("/status/addresses")
                                .and_then(|v| v.as_array())
                                .and_then(|addrs| {
                                    addrs.iter().find(|a| {
                                        a.get("type").and_then(|t| t.as_str()) == Some("InternalIP")
                                    })
                                })
                                .and_then(|a| a.get("address"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "OS-IMAGE" => obj
                                .pointer("/status/nodeInfo/osImage")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<unknown>")
                                .to_string(),
                            "SELECTOR" => match obj.pointer("/spec/selector") {
                                Some(Value::Object(map)) => map
                                    .iter()
                                    .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
                                    .collect::<Vec<_>>()
                                    .join(","),
                                _ => "<none>".into(),
                            },
                            "NOMINATED NODE" => obj
                                .pointer("/status/nominatedNodeName")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "READINESS GATES" => "<none>".into(),
                            "LABELS" => labels_string(obj),
                            _ => full_cols
                                .iter()
                                .position(|c| c == col)
                                .and_then(|idx| full.get(idx).cloned())
                                .unwrap_or_default(),
                        })
                        .collect();
                    row
                })
                .collect();
            if objects.is_empty() && !opts.no_headers {
                let ns_msg = if opts.all_namespaces {
                    "No resources found".to_string()
                } else {
                    format!(
                        "No resources found in {} namespace.",
                        opts.namespace.as_deref().unwrap_or("default")
                    )
                };
                eprintln!("{ns_msg}");
                return Ok(());
            }
            print_table(&cols, &rows, opts.no_headers);
        }
        other if other.starts_with("jsonpath=") => {
            let expr = &other["jsonpath=".len()..];
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                list_value(def, objects)
            };
            print!("{}", jsonpath(expr, &value).join(" "));
        }
        other if other.starts_with("jsonpath-as-json=") => {
            let expr = &other["jsonpath-as-json=".len()..];
            let value = list_value(def, objects);
            println!("{}", json!(jsonpath(expr, &value)));
        }
        other if other.starts_with("custom-columns=") => {
            let spec = &other["custom-columns=".len()..];
            let mut headers = Vec::new();
            let mut paths = Vec::new();
            for pair in spec.split(',') {
                if let Some((name, path)) = pair.split_once(':') {
                    headers.push(name.to_string());
                    paths.push(path.to_string());
                }
            }
            let rows: Vec<Vec<String>> = objects
                .iter()
                .map(|obj| {
                    paths
                        .iter()
                        .map(|p| {
                            let vals = jsonpath(&format!("{{{p}}}"), obj);
                            if vals.is_empty() {
                                "<none>".into()
                            } else {
                                vals.join(",")
                            }
                        })
                        .collect()
                })
                .collect();
            print_table(&headers, &rows, opts.no_headers);
        }
        other => bail!("error: output format \"{other}\" not recognized"),
    }
    Ok(())
}

async fn cmd_get(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    if opts.rest.is_empty() {
        bail!("error: You must specify the type of resource to get.");
    }
    // `get all` = pods, services, daemonsets, deployments, replicasets,
    // statefulsets, jobs, cronjobs (kubectl's list).
    let mut targets: Vec<(String, Vec<String>)> = Vec::new();
    for arg in &opts.rest {
        if let Some((ty, name)) = arg.split_once('/') {
            targets.push((ty.to_string(), vec![name.to_string()]));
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
    for (ty, names) in &targets {
        let def = resolve_def(&client, ty).await?;
        let ns = scope_ns(opts, &def);
        let mut objects = if names.is_empty() {
            client.list(&def.gvr, ns).await?
        } else {
            let mut found = Vec::new();
            for name in names {
                found.push(client.get(&def.gvr, ns, name).await?);
            }
            found
        };
        objects = filter_objects(opts, objects);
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
        print_objects(opts, &def, &objects, names.len() == 1)?;
        if opts.watch {
            watch_objects(&client, opts, &def).await?;
        }
    }
    Ok(())
}

async fn watch_objects(client: &KubeClient, opts: &GlobalOpts, def: &ResourceDef) -> Result<()> {
    let ns = scope_ns(opts, def);
    let (_, rv) = client.list_with_rv(&def.gvr, ns).await?;
    let stream = client
        .watch_stream(&def.gvr, ns, rv.as_deref().unwrap_or("0"))
        .await?;
    use futures::StreamExt;
    use futures::io::AsyncBufReadExt;
    let mut lines = stream.lines();
    while let Some(Ok(line)) = lines.next().await {
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(obj) = event.get("object") {
            let objects = filter_objects(opts, vec![obj.clone()]);
            if !objects.is_empty() {
                print_objects(opts, def, &objects, false)?;
            }
        }
    }
    Ok(())
}

async fn cmd_describe(opts: &GlobalOpts) -> Result<()> {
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
        for line in crate::app::describe_lines(&def, obj) {
            println!("{line}");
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
                    event.get("message").and_then(|v| v.as_str()).unwrap_or(""),
                );
            }
        }
    }
    Ok(())
}

pub fn parse_type_names(rest: &[String]) -> (String, Vec<String>) {
    if let Some((ty, name)) = rest[0].split_once('/') {
        let mut names = vec![name.to_string()];
        names.extend_from_slice(&rest[1..]);
        (ty.to_string(), names)
    } else {
        (rest[0].clone(), rest[1..].to_vec())
    }
}

async fn cmd_api_resources(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let discovered = client.discover().await?;
    let mut rows: Vec<Vec<String>> = discovered
        .iter()
        .map(|(gvr, namespaced, kind)| {
            vec![
                gvr.resource.clone(),
                String::new(),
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
    rows.sort();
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

async fn cmd_api_versions(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    for v in client.api_versions().await? {
        println!("{v}");
    }
    Ok(())
}

async fn cmd_version(opts: &GlobalOpts) -> Result<()> {
    let client_only = opts.rest.iter().any(|a| a == "--client");
    println!("Client Version: kube-oxide {}", env!("CARGO_PKG_VERSION"));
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

async fn cmd_cluster_info(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    println!(
        "Kubernetes control plane is running at {}",
        client.cluster_url.trim_end_matches('/')
    );
    let _ = client.server_version().await;
    println!("\nTo further debug and diagnose cluster problems, use 'kubectl cluster-info dump'.");
    Ok(())
}

async fn cmd_events(opts: &GlobalOpts) -> Result<()> {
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

async fn cmd_top(opts: &GlobalOpts) -> Result<()> {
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
                        vec![ns.into(), name.into(), cpu.clone(), mem.clone()]
                    } else {
                        vec![name.into(), cpu.clone(), mem.clone()]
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
            let mut rows: Vec<Vec<String>> = metrics
                .iter()
                .map(|(name, (cpu, mem))| vec![name.clone(), cpu.clone(), mem.clone()])
                .collect();
            rows.sort();
            print_table(
                &["NAME".into(), "CPU(cores)".into(), "MEMORY(bytes)".into()],
                &rows,
                opts.no_headers,
            );
        }
        other => bail!("error: unknown resource type \"{other}\" for top (pods|nodes)"),
    }
    Ok(())
}

async fn cmd_auth(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    match opts.rest.first().map(|s| s.as_str()) {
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

async fn cmd_explain(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let Some(target) = opts.rest.first() else {
        bail!("error: You must specify the type of resource to explain.");
    };
    let recursive = opts.rest.iter().any(|a| a == "--recursive");
    let mut parts = target.split('.');
    let resource = parts.next().unwrap_or("");
    let field_path: Vec<&str> = parts.collect();
    let def = resolve_def(&client, resource).await?;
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
        let resolved = resolve_ref(&schema, &definitions);
        let prop = resolved
            .pointer(&format!("/properties/{field}"))
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("error: field \"{field}\" does not exist"))?;
        schema = prop;
    }
    let resolved = resolve_ref(&schema, &definitions);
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

const HELP: &str = "\
kubectl-oxide controls the Kubernetes cluster manager (Rust port of kubectl).

Basic Commands:
  get             Display one or many resources
  describe        Show details of a specific resource or group of resources
  explain         Get documentation for a resource
  top             Display resource (CPU/memory) usage
  events          List events
  api-resources   Print the supported API resources on the server
  api-versions    Print the supported API versions on the server
  cluster-info    Display cluster information
  version         Print the client and server version information
  auth            Inspect authorization

Use \"kubectl-oxide <command> --help\" for more information about a command.
More commands are tracked in KUBECTL_PARITY.md.
";

pub async fn run(args: Vec<String>) -> i32 {
    let Some(command) = args.first().cloned() else {
        print!("{HELP}");
        return 0;
    };
    if command == "--help" || command == "-h" || command == "help" {
        print!("{HELP}");
        return 0;
    }
    let opts = match parse_args(&args[1..]) {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("error: {e}");
            return 1;
        }
    };
    let result = match command.as_str() {
        "get" => cmd_get(&opts).await,
        "describe" => cmd_describe(&opts).await,
        "api-resources" => cmd_api_resources(&opts).await,
        "api-versions" => cmd_api_versions(&opts).await,
        "version" => cmd_version(&opts).await,
        "cluster-info" => cmd_cluster_info(&opts).await,
        "events" => cmd_events(&opts).await,
        "top" => cmd_top(&opts).await,
        "auth" => cmd_auth(&opts).await,
        "explain" => cmd_explain(&opts).await,
        other => Err(anyhow::anyhow!(
            "error: unknown command \"{other}\" (see KUBECTL_PARITY.md for what's implemented)"
        )),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selector_matching() {
        let labels = json!({"app": "web", "tier": "frontend"});
        assert!(selector_matches("app=web", &labels));
        assert!(selector_matches("app=web,tier=frontend", &labels));
        assert!(!selector_matches("app=api", &labels));
        assert!(selector_matches("app!=api", &labels));
        assert!(selector_matches("app", &labels));
        assert!(selector_matches("!missing", &labels));
        assert!(selector_matches("app in (web,api)", &labels));
        assert!(selector_matches("app notin (api)", &labels));
    }

    #[test]
    fn jsonpath_basics() {
        let value = json!({"items": [{"metadata": {"name": "a"}}, {"metadata": {"name": "b"}}]});
        assert_eq!(jsonpath("{.items[*].metadata.name}", &value), ["a", "b"]);
        assert_eq!(jsonpath("{.items[0].metadata.name}", &value), ["a"]);
    }

    #[test]
    fn arg_parsing() {
        let args: Vec<String> = ["po", "-A", "-o", "wide", "-l", "app=web"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let opts = parse_args(&args).unwrap();
        assert!(opts.all_namespaces);
        assert_eq!(opts.output.as_deref(), Some("wide"));
        assert_eq!(opts.rest, ["po"]);
    }
}
