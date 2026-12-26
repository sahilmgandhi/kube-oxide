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

/// One classified watch stream line (#120). A 410 can arrive
/// three ways: an in-stream `{"type":"ERROR","object":Status}`
/// event, a bare Status line, or (handled by callers) an HTTP
/// error opening the watch. All three mean the same thing:
/// the resourceVersion is expired, relist for a fresh one —
/// never reconnect with the stale version.
#[derive(Debug)]
pub(crate) enum WatchLine {
    Bookmark(Option<String>),
    /// 410 Gone / Expired / too-old resourceVersion: relist.
    Expired,
    /// Any other watch ERROR: surface it.
    Error(String),
    Object(Value),
    Ignore,
}

fn rv_string(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn status_expired(status: &Value) -> bool {
    let code = match status.get("code") {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.parse().ok(),
        _ => None,
    };
    let reason = status.get("reason").and_then(|v| v.as_str()).unwrap_or("");
    let message = status
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_lowercase();
    code == Some(410)
        || reason.eq_ignore_ascii_case("Expired")
        || message.contains("too old")
        || message.contains("resourceversion") && message.contains("expired")
}

pub(crate) fn classify_watch_line(line: &str) -> WatchLine {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return WatchLine::Ignore;
    };
    let event = t::WatchEvent::parse(&value);
    let ty = event.type_.unwrap_or("");
    if ty.eq_ignore_ascii_case("BOOKMARK") {
        return WatchLine::Bookmark(rv_string(
            event
                .object
                .as_ref()
                .and_then(|o| o.pointer("/metadata/resourceVersion")),
        ));
    }
    if ty.eq_ignore_ascii_case("ERROR") {
        return match &event.object {
            Some(status) if status_expired(status) => WatchLine::Expired,
            _ => WatchLine::Error(event.error_message().unwrap_or("watch error").to_string()),
        };
    }
    // Bare Status line (no watch envelope): a failure status is
    // a watch error, 410/Expired means relist.
    if value.get("kind").and_then(|v| v.as_str()) == Some("Status")
        && value.get("status").and_then(|v| v.as_str()) == Some("Failure")
    {
        return if status_expired(&value) {
            WatchLine::Expired
        } else {
            WatchLine::Error(
                value
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("watch error")
                    .to_string(),
            )
        };
    }
    match event.object {
        Some(obj) => WatchLine::Object(obj),
        None => WatchLine::Ignore,
    }
}

/// Fresh resourceVersion from a (re)list, without printing the
/// items: the list metadata version, else the newest item
/// version. Watching from "0" when a version was available
/// replays every object as ADDED (re-printing what `get`
/// already showed, #120); "0" is only for an empty collection
/// with no version at all.
pub(crate) fn rv_or_max_item(items: &[Value], rv: Option<String>) -> String {
    if let Some(rv) = rv.filter(|rv| !rv.is_empty()) {
        return rv;
    }
    items
        .iter()
        .filter_map(|obj| {
            rv_string(obj.pointer("/metadata/resourceVersion"))
                .and_then(|rv| rv.parse::<u64>().ok())
        })
        .max()
        .map(|rv| rv.to_string())
        .unwrap_or_else(|| "0".into())
}

/// Relist for a fresh resourceVersion (items discarded, never
/// re-printed). A failed relist is retried with backoff and
/// then surfaced — never papered over by reconnecting the
/// watch with the stale version (#120).
async fn relist_rv(
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    failures: &mut u32,
) -> Result<String> {
    loop {
        match client.list_with_rv(&def.gvr, ns).await {
            Ok((items, rv)) => return Ok(rv_or_max_item(&items, rv)),
            Err(e) => {
                *failures += 1;
                if *failures > 20 {
                    return Err(e);
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        }
    }
}

pub(crate) async fn watch_objects(
    client: &KubeClient,
    opts: &GlobalOpts,
    def: &ResourceDef,
    names: &[String],
) -> Result<()> {
    let ns = scope_ns(opts, client, def);
    let (items, rv) = client.list_with_rv(&def.gvr, ns).await?;
    let mut rv = rv_or_max_item(&items, rv);
    let mut first = true;
    // Consecutive disconnects without progress (a BOOKMARK or
    // an object event). A healthy watch that the server times
    // out periodically reconnects indefinitely, like kubectl;
    // a watch that only ever 410s/errors gives up instead of
    // looping on a stale resourceVersion forever (#120).
    let mut failures = 0u32;
    loop {
        let named_fs;
        let field_selector = if names.len() == 1 {
            named_fs = format!("metadata.name={}", names[0]);
            Some(named_fs.as_str())
        } else {
            opts.field_selector.as_deref()
        };
        let stream = match client
            .watch_stream_selectors(&def.gvr, ns, &rv, opts.selector.as_deref(), field_selector)
            .await
        {
            Ok(stream) => stream,
            Err(e) => {
                // HTTP 410 on open (expired RV) or any other
                // open failure: relist for a fresh RV before
                // reconnecting, never retry the stale one.
                failures += 1;
                if failures > 20 {
                    return Err(e);
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                rv = relist_rv(client, def, ns, &mut failures).await?;
                continue;
            }
        };
        use futures::StreamExt;
        let mut lines = stream;
        let mut relist = false;
        let mut progress = false;
        while let Some(item) = lines.next().await {
            let line = match item {
                Ok(line) => line,
                Err(_) => {
                    // Broken stream (reset, oversized event):
                    // relist + reconnect, like a 410, instead
                    // of exiting or retrying the stale RV.
                    relist = true;
                    break;
                }
            };
            match classify_watch_line(&line) {
                WatchLine::Bookmark(new_rv) => {
                    if let Some(new_rv) = new_rv {
                        rv = new_rv;
                    }
                    progress = true;
                }
                WatchLine::Expired => {
                    relist = true;
                    break;
                }
                WatchLine::Error(message) => {
                    bail!(
                        "error: watch {}: {}",
                        def.gvr.resource,
                        crate::ui::clean_text(&message)
                    );
                }
                WatchLine::Object(obj) => {
                    progress = true;
                    if let Some(new_rv) = rv_string(obj.pointer("/metadata/resourceVersion")) {
                        rv = new_rv;
                    }
                    if !names.is_empty() && !names.iter().any(|n| n == obj_name(&obj)) {
                        continue;
                    }
                    let objects = filter_objects(opts, vec![obj]);
                    if !objects.is_empty() {
                        let mut event_opts = opts.clone();
                        if !(first && opts.watch_only) {
                            event_opts.no_headers = true;
                        }
                        first = false;
                        // Single object per event: -o json/yaml
                        // is the object, not kind: List.
                        print_objects(&event_opts, def, &objects, true)?;
                        use std::io::Write;
                        let _ = std::io::stdout().flush();
                    }
                }
                WatchLine::Ignore => {}
            }
        }
        // Stream ended (server timeout), 410/ERROR-expired, or
        // broken stream: reconnect, relisting first whenever
        // the version may be stale. Relist items are never
        // printed, so nothing already shown repeats.
        if progress {
            failures = 0;
        } else {
            failures += 1;
            if failures > 20 {
                bail!("error: watch {}: too many reconnects", def.gvr.resource);
            }
        }
        if relist {
            rv = relist_rv(client, def, ns, &mut failures).await?;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

#[cfg(test)]
mod watch_line_tests {
    use super::*;
    use std::assert_matches;

    #[test]
    fn expired_410_forms_relist() {
        // In-stream ERROR event, numeric code.
        assert_matches!(
            classify_watch_line(
                r#"{"type":"ERROR","object":{"kind":"Status","status":"Failure","reason":"Expired","code":410,"message":"too old resource version: 41 (99)"}}"#
            ),
            WatchLine::Expired
        );
        // Reason/message only, no code.
        assert_matches!(
            classify_watch_line(
                r#"{"type":"ERROR","object":{"kind":"Status","status":"Failure","reason":"Expired","message":"The resourceVersion for the provided watch is too old."}}"#
            ),
            WatchLine::Expired
        );
        // Bare Status line, string code.
        assert_matches!(
            classify_watch_line(
                r#"{"kind":"Status","status":"Failure","code":"410","message":"gone"}"#
            ),
            WatchLine::Expired
        );
        // Other ERRORs surface, bookmarks/objects pass through.
        assert_matches!(
            classify_watch_line(
                r#"{"type":"ERROR","object":{"kind":"Status","status":"Failure","code":403,"message":"forbidden"}}"#
            ),
            WatchLine::Error(_)
        );
        assert_matches!(
            classify_watch_line(
                r#"{"type":"BOOKMARK","object":{"metadata":{"resourceVersion":"99"}}}"#
            ),
            WatchLine::Bookmark(Some(rv)) if rv == "99"
        );
        assert_matches!(
            classify_watch_line(r#"{"type":"ADDED","object":{"metadata":{"name":"web-1"}}}"#),
            WatchLine::Object(_)
        );
        assert_matches!(classify_watch_line("not json"), WatchLine::Ignore);
    }

    #[test]
    fn relist_rv_never_falls_back_to_zero_with_items() {
        let items = vec![
            serde_json::json!({"metadata": {"name": "a", "resourceVersion": "40"}}),
            serde_json::json!({"metadata": {"name": "b", "resourceVersion": "42"}}),
        ];
        assert_eq!(rv_or_max_item(&items, Some("99".into())), "99");
        assert_eq!(rv_or_max_item(&items, None), "42");
        assert_eq!(rv_or_max_item(&[], None), "0");
    }
}
