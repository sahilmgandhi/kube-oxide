// SPDX-License-Identifier: Apache-2.0
//! Non-interactive agent/MCP commands (split from tui.rs, #87).

use super::*;

pub(crate) async fn run_agent_command(cli: &Cli) -> Result<()> {
    let cfg = load_config_async(cli).await;
    let client = if cli.demo {
        None
    } else {
        Some(KubeClient::connect(cli).await?)
    };
    // Effective read-only: --write overrides config, --readonly or
    // config readOnly otherwise (#45).
    let readonly = if cli.write {
        false
    } else if cli.readonly {
        true
    } else {
        cfg.read_only
    };
    let is_mcp = matches!(cli.subcommand, Some(Sub::Mcp));
    // Single-object commands default to the kubeconfig context
    // namespace (like kubectl), not always "default".
    let context_ns = client
        .as_ref()
        .map(|c| c.default_namespace.clone())
        .filter(|ns| !ns.is_empty())
        .unwrap_or_else(|| "default".to_string());
    // Namespace precedence (#124): -n, then config
    // defaultNamespace/namespace.active, then the kubeconfig
    // context namespace. -A means all namespaces.
    let configured_ns = cli
        .namespace
        .clone()
        .or_else(|| cfg.default_namespace.clone());
    // `namespace.active: all` means all namespaces, not a
    // literal namespace named "all" (#152).
    let all_namespaces = cli.all_namespaces
        || configured_ns
            .as_deref()
            .is_some_and(crate::config::is_all_namespaces);
    let configured_ns = configured_ns.filter(|ns| !crate::config::is_all_namespaces(ns));
    let agent = crate::agent::Agent {
        client,
        demo: cli.demo,
        write: cli.write,
        readonly,
        aliases: cfg.aliases.clone(),
        // CLI --show-secrets is explicit; MCP additionally needs
        // --write, and read-only always redacts (#45).
        show_secrets: cli.show_secrets && !readonly && (!is_mcp || cli.write),
        default_namespace: if all_namespaces {
            None
        } else {
            configured_ns.clone()
        },
        kubeconfig: cli.kubeconfig.clone(),
        context: cli.context.clone(),
        cluster: cli.cluster.clone(),
        user: cli.user.clone(),
        self_exe: None,
    };
    let default_ns_owned = configured_ns.clone().unwrap_or_else(|| context_ns.clone());
    let ns = if all_namespaces {
        None
    } else {
        Some(default_ns_owned.as_str())
    };
    let default_ns = default_ns_owned.as_str();
    let object_ns = if all_namespaces {
        None
    } else {
        Some(default_ns)
    };
    if is_mcp {
        return crate::agent::run_mcp(agent).await;
    }
    let (value, output) =
        if let Some(r) = agent_dispatch_a(cli, &agent, ns, default_ns, object_ns).await {
            r
        } else if let Some(r) = agent_dispatch_b(cli, &agent, ns, default_ns, object_ns).await {
            r
        } else {
            unreachable!("agent_dispatch dispatch")
        };
    match value {
        Ok(value) => {
            print_agent_output(&value, &output)?;
            Ok(())
        }
        Err(e) => {
            eprintln!(
                "{}",
                serde_json::json!({"error": crate::ui::clean_lines(&format!("{e:#}"))})
            );
            Err(crate::util::ExitError(1).into())
        }
    }
}

async fn agent_dispatch_a(
    cli: &Cli,
    agent: &crate::agent::Agent,
    ns: Option<&str>,
    default_ns: &str,
    object_ns: Option<&str>,
) -> Option<(Result<serde_json::Value>, String)> {
    if !matches!(
        &cli.subcommand,
        Some(Sub::List { .. })
            | Some(Sub::Get { .. })
            | Some(Sub::Describe { .. })
            | Some(Sub::Logs { .. })
            | Some(Sub::Events { .. })
            | Some(Sub::Pulse { .. })
            | Some(Sub::Sanitize { .. })
    ) {
        return None;
    }
    let result: (Result<serde_json::Value>, String) = async {
        match &cli.subcommand {
            Some(Sub::List {
                resource,
                filter,
                raw,
                output,
            }) => (
                agent.list(resource, ns, filter.as_deref(), *raw).await,
                output.clone(),
            ),
            Some(Sub::Get {
                resource,
                name,
                output,
            }) => (agent.get(resource, object_ns, name).await, output.clone()),
            Some(Sub::Describe {
                resource,
                name,
                output,
            }) => (
                agent.describe(resource, object_ns, name).await,
                output.clone(),
            ),
            Some(Sub::Logs {
                pod,
                container,
                tail,
                previous,
                since_seconds,
                output,
            }) => (
                agent
                    .logs(
                        default_ns,
                        pod,
                        container.as_deref(),
                        *tail,
                        *previous,
                        *since_seconds,
                    )
                    .await,
                output.clone(),
            ),
            Some(Sub::Events {
                warnings_only,
                output,
            }) => (agent.events(ns, *warnings_only).await, output.clone()),
            Some(Sub::Pulse { output }) => (agent.pulse(ns).await, output.clone()),
            Some(Sub::Sanitize { output }) => (agent.sanitize(ns).await, output.clone()),
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn agent_dispatch_b(
    cli: &Cli,
    agent: &crate::agent::Agent,
    _ns: Option<&str>,
    default_ns: &str,
    object_ns: Option<&str>,
) -> Option<(Result<serde_json::Value>, String)> {
    if !matches!(
        &cli.subcommand,
        Some(Sub::Resources { .. })
            | Some(Sub::Scale { .. })
            | Some(Sub::Restart { .. })
            | Some(Sub::Delete { .. })
    ) {
        return None;
    }
    let result: (Result<serde_json::Value>, String) = async {
        match &cli.subcommand {
            Some(Sub::Resources { output }) => (Ok(agent.resources()), output.clone()),
            Some(Sub::Scale {
                resource,
                name,
                replicas,
            }) => (
                agent.scale(resource, default_ns, name, *replicas).await,
                "json".into(),
            ),
            Some(Sub::Restart { resource, name }) => (
                agent.restart(resource, default_ns, name).await,
                "json".into(),
            ),
            Some(Sub::Delete { resource, name }) => {
                (agent.delete(resource, object_ns, name).await, "json".into())
            }

            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

pub(crate) fn print_agent_output(value: &serde_json::Value, output: &str) -> Result<()> {
    match output {
        "json" => println!("{}", serde_json::to_string_pretty(value)?),
        "yaml" => print!("{}", crate::yaml::to_string(value)?),
        "table" => print_table(value),
        other => anyhow::bail!("unknown output {other} (json|yaml|table)"),
    }
    Ok(())
}

/// `-o table` for every agent shape (list/events/resources/findings/
/// pulse/get/describe/logs), never raw JSON (#23). Cluster-controlled
/// text is cleaned so crafted names can't inject terminal codes.
pub(crate) fn print_table(value: &serde_json::Value) {
    use serde_json::Value;
    let cell = print_table_cell;
    let render = print_table_render;
    let arr = |key: &str| value.get(key).and_then(|v| v.as_array());
    if print_table_items(value) {
        return;
    }
    if print_table_describe(value) {
        return;
    }
    if print_table_events(value) {
        return;
    }
    if print_table_resources(value) {
        return;
    }
    if print_table_findings(value) {
        return;
    }
    if let Some(lines) = arr("lines") {
        for line in lines {
            println!("{}", cell(Some(line)));
        }
    } else if let Some(obj) = value.as_object() {
        // pulse / get / misc: key-value table, nested flattened one level.
        let mut rows = Vec::new();
        for (k, v) in obj {
            match v {
                Value::Object(inner) => {
                    for (ik, iv) in inner {
                        rows.push(vec![format!("{k}.{ik}"), cell(Some(iv))]);
                    }
                }
                Value::Array(_) => rows.push(vec![
                    k.clone(),
                    format!("[{} items]", v.as_array().map(|a| a.len()).unwrap_or(0)),
                ]),
                _ => rows.push(vec![k.clone(), cell(Some(v))]),
            }
        }
        render(vec!["KEY".into(), "VALUE".into()], rows);
    } else {
        println!("{}", cell(Some(value)));
    }
}

fn print_table_cell(v: Option<&serde_json::Value>) -> String {
    use serde_json::Value;
    let s = match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|x| match x {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    crate::ui::clean_text(&s)
}

fn print_table_render(headers: Vec<String>, rows: Vec<Vec<String>>) {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.len()).collect();
    for row in &rows {
        for (i, c) in row.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(c.chars().count());
            }
        }
    }
    let line = |row: &[String]| {
        row.iter()
            .enumerate()
            .map(|(i, c)| {
                format!(
                    "{:<width$}",
                    crate::ui::clean_text(c),
                    width = widths.get(i).copied().unwrap_or(0)
                )
            })
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    println!("{}", line(&headers));
    for row in &rows {
        println!("{}", line(row));
    }
}

fn print_table_items(value: &serde_json::Value) -> bool {
    let cell = print_table_cell;
    let render = print_table_render;
    let arr = |key: &str| value.get(key).and_then(|v| v.as_array());
    if let Some(items) = arr("items") {
        // list: column_order from agent, no duplicated name/namespace.
        let headers: Vec<String> = value
            .get("column_order")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_else(|| vec!["NAMESPACE".into(), "NAME".into()]);
        let rows = items
            .iter()
            .map(|item| {
                headers
                    .iter()
                    .map(|h| {
                        let key = h.to_lowercase();
                        if key == "name" || key == "namespace" {
                            cell(item.get(&key))
                        } else {
                            cell(item.get("columns").and_then(|c| c.get(&key)))
                        }
                    })
                    .collect()
            })
            .collect();
        render(headers, rows);
        true
    } else {
        false
    }
}

fn print_table_describe(value: &serde_json::Value) -> bool {
    let cell = print_table_cell;
    let render = print_table_render;
    let arr = |key: &str| value.get(key).and_then(|v| v.as_array());
    if let Some(text) = value.get("describe").and_then(|v| v.as_str()) {
        // Describe carries an events array too; checking events
        // first dropped the description text (#52).
        // Clean per line: clean_text strips newlines too.
        for line in text.lines() {
            println!("{}", crate::ui::clean_text(line));
        }
        if let Some(events) = arr("events").filter(|e| !e.is_empty()) {
            println!();
            println!("Events:");
            let headers = ["TYPE", "REASON", "COUNT", "LAST SEEN", "MESSAGE"]
                .iter()
                .map(|s| s.to_string())
                .collect();
            let rows = events
                .iter()
                .map(|e| {
                    vec![
                        cell(e.get("type")),
                        cell(e.get("reason")),
                        crate::resource::event_count(e)
                            .map(|c| c.to_string())
                            .unwrap_or_default(),
                        crate::resource::event_last_seen(e)
                            .unwrap_or_default()
                            .to_string(),
                        crate::resource::event_message(e)
                            .map(crate::ui::clean_text)
                            .unwrap_or_default(),
                    ]
                })
                .collect();
            render(headers, rows);
        }
        true
    } else {
        false
    }
}

fn print_table_events(value: &serde_json::Value) -> bool {
    let cell = print_table_cell;
    let render = print_table_render;
    let arr = |key: &str| value.get(key).and_then(|v| v.as_array());
    if let Some(events) = arr("events") {
        let headers = [
            "NAMESPACE",
            "TYPE",
            "REASON",
            "OBJECT",
            "COUNT",
            "LAST SEEN",
            "MESSAGE",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let rows = events
            .iter()
            .map(|e| {
                vec![
                    cell(e.get("namespace")),
                    cell(e.get("type")),
                    cell(e.get("reason")),
                    match (cell(e.get("object_kind")), cell(e.get("object"))) {
                        (k, n) if !k.is_empty() => format!("{}/{n}", k.to_lowercase()),
                        (_, n) => n,
                    },
                    cell(e.get("count")),
                    cell(e.get("last_seen")),
                    cell(e.get("message")),
                ]
            })
            .collect();
        render(headers, rows);
        true
    } else {
        false
    }
}

fn print_table_resources(value: &serde_json::Value) -> bool {
    let cell = print_table_cell;
    let render = print_table_render;
    let arr = |key: &str| value.get(key).and_then(|v| v.as_array());
    if let Some(resources) = arr("resources") {
        let headers = [
            "RESOURCE",
            "GROUP",
            "VERSION",
            "KIND",
            "NAMESPACED",
            "ALIASES",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let rows = resources
            .iter()
            .map(|r| {
                [
                    "resource",
                    "group",
                    "version",
                    "kind",
                    "namespaced",
                    "aliases",
                ]
                .iter()
                .map(|k| cell(r.get(k)))
                .collect()
            })
            .collect();
        render(headers, rows);
        true
    } else {
        false
    }
}

fn print_table_findings(value: &serde_json::Value) -> bool {
    let cell = print_table_cell;
    let render = print_table_render;
    let arr = |key: &str| value.get(key).and_then(|v| v.as_array());
    if let Some(findings) = arr("findings") {
        let headers = ["NAMESPACE", "POD", "CONTAINER", "SEVERITY", "ISSUE"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let rows = findings
            .iter()
            .map(|f| {
                ["namespace", "pod", "container", "severity", "issue"]
                    .iter()
                    .map(|k| cell(f.get(k)))
                    .collect()
            })
            .collect();
        render(headers, rows);
        true
    } else {
        false
    }
}

pub(crate) async fn print_info(cli: &Cli) {
    let cfg = load_config_async(cli).await;
    println!("k9s-oxide {}", env!("CARGO_PKG_VERSION"));
    println!(
        "Config:  {}",
        cfg.config_path
            .as_ref()
            .map(|p| crate::ui::clean_text(&p.display().to_string()))
            .unwrap_or_else(|| {
                "none found (K9S_CONFIG_DIR exclusively when set, else kube-oxide/ then k9s/ XDG and macOS dirs)"
                    .into()
            })
    );
    println!(
        "Aliases: {}",
        cfg.aliases_path
            .as_ref()
            .map(|p| crate::ui::clean_text(&p.display().to_string()))
            .unwrap_or_else(|| "none found".into())
    );
    println!(
        "Log:     {}",
        crate::ui::clean_text(cli.log_file.as_deref().unwrap_or("stderr (default)"))
    );
    let cli_for_contexts = cli.clone();
    let contexts = tokio::task::spawn_blocking(move || list_contexts(&cli_for_contexts))
        .await
        .unwrap_or_default();
    if contexts.is_empty() {
        println!("Contexts: none (no kubeconfig found; --demo works without one)");
    } else {
        println!("Contexts:");
        for ctx in contexts {
            // Kubeconfig-controlled names: strip terminal escapes.
            println!(
                "  {}{} cluster={} user={} namespace={}",
                if ctx.current { "* " } else { "  " },
                crate::ui::clean_text(&ctx.name),
                crate::ui::clean_text(&ctx.cluster),
                crate::ui::clean_text(&ctx.user),
                crate::ui::clean_text(if ctx.namespace.is_empty() {
                    "default"
                } else {
                    &ctx.namespace
                })
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn print_agent_output_json_and_yaml() {
        let v = json!({"name": "web", "replicas": 3});
        assert!(print_agent_output(&v, "json").is_ok());
        assert!(print_agent_output(&v, "yaml").is_ok());
        assert!(print_agent_output(&v, "table").is_ok());
    }
}
