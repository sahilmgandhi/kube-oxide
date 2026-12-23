use super::*;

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
    let mut rv = rv.unwrap_or_else(|| "0".into());
    let mut first = true;
    let mut failures = 0u32;
    // Reconnect on stream end / 410 Gone (relist), skip
    // BOOKMARKs, surface ERRORs, and print each event as a
    // single object — never wrapped in a List (#120).
    loop {
        let stream = match client.watch_stream(&def.gvr, ns, &rv).await {
            Ok(stream) => stream,
            Err(e) => {
                failures += 1;
                if failures > 5 {
                    return Err(e);
                }
                tokio::time::sleep(std::time::Duration::from_millis(250 * u64::from(failures)))
                    .await;
                // A stale resourceVersion is the usual cause.
                if let Ok((_, fresh)) = client.list_with_rv(&def.gvr, ns).await {
                    rv = fresh.unwrap_or_else(|| "0".into());
                }
                continue;
            }
        };
        use futures::StreamExt;
        let mut lines = stream;
        let mut relist = false;
        while let Some(item) = lines.next().await {
            let line =
                item.map_err(|e| anyhow::anyhow!("error: watch {}: {e}", def.gvr.resource))?;
            let Ok(event_value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let event = t::WatchEvent::parse(&event_value);
            match event.type_ {
                Some("BOOKMARK") => {
                    if let Some(new_rv) = event
                        .object
                        .as_ref()
                        .and_then(|o| o.pointer("/metadata/resourceVersion"))
                        .and_then(|v| v.as_str())
                    {
                        rv = new_rv.to_string();
                    }
                    continue;
                }
                Some("ERROR") => {
                    let message = event.error_message().unwrap_or("watch error");
                    let code = event
                        .object
                        .as_ref()
                        .and_then(|o| o.get("code"))
                        .and_then(|v| v.as_i64());
                    if code == Some(410) || message.contains("too old resource version") {
                        relist = true;
                        break;
                    }
                    bail!(
                        "error: watch {}: {}",
                        def.gvr.resource,
                        crate::ui::clean_text(message)
                    );
                }
                _ => {}
            }
            failures = 0;
            if let Some(obj) = event.object {
                if let Some(new_rv) = obj
                    .pointer("/metadata/resourceVersion")
                    .and_then(|v| v.as_str())
                {
                    rv = new_rv.to_string();
                }
                let objects = filter_objects(opts, vec![obj]);
                if !objects.is_empty() {
                    let mut event_opts = opts.clone();
                    if !(first && opts.watch_only) {
                        event_opts.no_headers = true;
                    }
                    first = false;
                    // Single object per event: -o json/yaml is
                    // the object, not kind: List.
                    print_objects(&event_opts, def, &objects, true)?;
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                }
            }
        }
        // Stream ended (server timeout) or 410: reconnect.
        failures += 1;
        if failures > 20 {
            bail!("error: watch {}: too many reconnects", def.gvr.resource);
        }
        if relist {
            let (_, fresh) = client.list_with_rv(&def.gvr, ns).await?;
            rv = fresh.unwrap_or_else(|| "0".into());
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}
