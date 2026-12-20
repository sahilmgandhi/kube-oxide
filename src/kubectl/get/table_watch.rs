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
        let Ok(event_value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(obj) = t::WatchEvent::parse(&event_value).object {
            let objects = filter_objects(opts, vec![obj]);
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
