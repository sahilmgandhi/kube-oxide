use super::*;

pub(crate) fn owned_strs(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| v.to_string()).collect()
}

/// Parse an `apidiscovery.k8s.io/v2` APIGroupDiscoveryList.
/// Versions are in preference order; walk all of them, keeping the
/// first (most preferred) version defining each resource name in
/// the group — multi-version CRDs serve some resources only in a
/// non-preferred version (#67). Returns empty for any other
/// document kind (legacy fallback).
pub(crate) fn parse_aggregated_discovery(doc: &Value) -> Vec<DiscoveredResource> {
    let mut out = Vec::new();
    let list = ApiGroupDiscoveryList::parse(doc);
    if list.kind != Some("APIGroupDiscoveryList") {
        return out;
    }
    let Some(items) = list.items else {
        return out;
    };
    for item in &items {
        let group = item.metadata.name.unwrap_or("");
        let Some(versions) = &item.versions else {
            continue;
        };
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for version in versions {
            let Some(resources) = &version.resources else {
                continue;
            };
            if resources.is_empty() {
                continue;
            }
            let version_name = version.version.unwrap_or("");
            if version_name.is_empty() {
                continue;
            }
            for res in resources {
                let name = res.resource.unwrap_or("");
                // Skip subresources (pods/log, deployments/scale, ...)
                // and resources an earlier (preferred) version of
                // this group already defined.
                if name.is_empty()
                    || name.contains('/')
                    || res.verbs.is_empty()
                    || !seen.insert(name)
                {
                    continue;
                }
                out.push(DiscoveredResource {
                    gvr: Gvr::new(group, version_name, name),
                    namespaced: res.scope == Some("Namespaced"),
                    kind: res
                        .response_kind
                        .as_ref()
                        .and_then(|k| k.kind)
                        .unwrap_or("")
                        .to_string(),
                    shortnames: owned_strs(&res.short_names),
                    verbs: owned_strs(&res.verbs),
                    categories: owned_strs(&res.categories),
                    singular_name: res.singular_resource.unwrap_or("").to_string(),
                });
            }
        }
    }
    out
}

pub(crate) fn collect_discovery(
    doc: &Value,
    group: &str,
    version: &str,
    out: &mut Vec<DiscoveredResource>,
) {
    let list = ApiResourceList::parse(doc);
    let Some(resources) = list.resources else {
        return;
    };
    for res in &resources {
        let name = res.name.unwrap_or("");
        // Skip subresources (pods/log, deployments/scale, ...).
        // Non-listable resources stay: api-resources shows them.
        if name.is_empty() || name.contains('/') || res.verbs.is_empty() {
            continue;
        }
        out.push(DiscoveredResource {
            gvr: Gvr::new(group, version, name),
            namespaced: res.namespaced,
            kind: res.kind.unwrap_or("").to_string(),
            shortnames: owned_strs(&res.short_names),
            verbs: owned_strs(&res.verbs),
            categories: owned_strs(&res.categories),
            singular_name: res.singular_name.unwrap_or("").to_string(),
        });
    }
}

pub(crate) fn dedupe_discovered(out: &mut Vec<DiscoveredResource>) {
    let mut seen = std::collections::HashSet::new();
    out.retain(|r| {
        seen.insert((
            r.gvr.group.clone(),
            r.gvr.version.clone(),
            r.gvr.resource.clone(),
        ))
    });
}

// ---- server-side Table parsing ----
// TableDoc and friends live in crate::types (#85).

pub(crate) fn is_table_unsupported(err: &anyhow::Error) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("406") || msg.contains("notacceptable") || msg.contains("not acceptable")
}

pub(crate) fn table_cell_string(cell: &Value) -> String {
    match cell {
        Value::String(s) => s.clone(),
        Value::Null => "<none>".to_string(),
        other => other.to_string(),
    }
}

/// Parse one Table (or plain-list/object fallback) response page.
/// Typed deserialization keeps only columns, cells, and row
/// metadata — the memory win over full objects is the point (#54).
pub(crate) fn parse_table_page(text: &str) -> Result<(TableResult, Option<String>)> {
    let doc: TableDoc =
        serde_json::from_str(text).map_err(|e| anyhow!("parsing table response: {e}"))?;
    if doc.kind == "Table" && !doc.columns.is_empty() {
        let cont = doc.metadata.cont.filter(|s| !s.is_empty());
        let table = TableData {
            columns: doc
                .columns
                .into_iter()
                .map(|c| TableColumn {
                    name: c.name,
                    priority: c.priority,
                })
                .collect(),
            rows: doc
                .rows
                .into_iter()
                .map(|row| {
                    let meta = row.object.map(|o| o.metadata).unwrap_or_default();
                    TableRow {
                        cells: row.cells.iter().map(table_cell_string).collect(),
                        name: meta.name,
                        namespace: meta.namespace,
                        labels: meta.labels.into_iter().collect(),
                    }
                })
                .collect(),
        };
        return Ok((TableResult::Table(table), cont));
    }
    // Server ignored as=Table: plain list or single object.
    let value: Value =
        serde_json::from_str(text).map_err(|e| anyhow!("parsing list response: {e}"))?;
    let page = ListResponse::parse(&value);
    let cont = page.cont();
    let objects = match page.items {
        Some(items) => items,
        None => vec![value],
    };
    Ok((TableResult::Objects(objects), cont))
}

// ---- discovery disk cache ----
