use super::*;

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
                let git = t::VersionInfo::parse(server)
                    .git_version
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
    let super::typed::TypedCommand::Events(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let gvr = Gvr::new("", "v1", "events");
    // Context namespace, not hardcoded "default" (#120).
    let ns_owned;
    let ns = if opts.all_namespaces {
        None
    } else {
        ns_owned = opts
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
        Some(ns_owned.as_str())
    };
    let mut events = filter_objects(opts, client.list(&gvr, ns).await?);
    // --for TYPE/NAME: resolve shortnames/plurals to Kind (#146).
    if let Some(for_object) = &args.for_object {
        let (kind, name) = for_object
            .split_once('/')
            .ok_or_else(|| anyhow::anyhow!("error: --for must be TYPE/NAME"))?;
        let resolved = resolve_def(&client, kind)
            .await
            .map(|d| d.kind)
            .unwrap_or_else(|_| kind.to_string());
        events.retain(|e| {
            let (ekind, ename) = crate::resource::event_object(e);
            ename == Some(name)
                && ekind.is_some_and(|k| {
                    k.eq_ignore_ascii_case(&resolved) || k.eq_ignore_ascii_case(kind)
                })
        });
    }
    // --types Normal,Warning
    if let Some(types) = &args.types {
        let wanted: Vec<&str> = types.split(',').map(str::trim).collect();
        events.retain(|e| {
            t::Event::parse(e)
                .and_then(|ev| ev.type_)
                .is_some_and(|t| wanted.iter().any(|w| w.eq_ignore_ascii_case(t)))
        });
    }
    // Sort by last seen (lastTimestamp/eventTime), not creation.
    events.sort_by(|a, b| {
        let ta = crate::resource::event_last_seen(a).unwrap_or("");
        let tb = crate::resource::event_last_seen(b).unwrap_or("");
        ta.cmp(tb)
    });
    if opts.output.is_some() && !opts.watch {
        let def = ResourceDef {
            gvr: gvr.clone(),
            kind: "Event".into(),
            namespaced: true,
            aliases: &[],
        };
        return print_objects(opts, &def, &events, false);
    }
    let now = now_unix();
    let (headers, rows) = events_table(&events, opts.all_namespaces, now);
    print_table(&headers, &rows, opts.no_headers);
    if opts.watch {
        // Stream new events as they arrive (#146).
        let rv = events
            .iter()
            .filter_map(|e| e.pointer("/metadata/resourceVersion")?.as_str())
            .filter_map(|v| v.parse::<u64>().ok())
            .max()
            .map(|v| v.to_string())
            .unwrap_or_else(|| "0".into());
        let stream = client.watch_stream(&gvr, ns, &rv).await?;
        use futures::StreamExt;
        let mut lines = stream;
        while let Some(line) = lines.next().await {
            let line = line?;
            let Ok(doc) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let Some(obj) = doc.get("object").cloned() else {
                continue;
            };
            if doc.get("type").and_then(|v| v.as_str()) == Some("ERROR") {
                bail!("error: events watch failed");
            }
            let (headers, rows) = events_table(&[obj], opts.all_namespaces, now_unix());
            print_table(&headers, &rows, true);
            use std::io::Write;
            let _ = std::io::stdout().flush();
        }
    }
    Ok(())
}

/// Events table; `-A` prepends NAMESPACE like upstream (#132).
pub(crate) fn events_table(
    events: &[Value],
    all_namespaces: bool,
    now: i64,
) -> (Vec<String>, Vec<Vec<String>>) {
    let rows: Vec<Vec<String>> = events
        .iter()
        .map(|e| {
            let event = t::Event::parse(e).unwrap_or_default();
            let count = event.count();
            // LAST SEEN from lastTimestamp; "xN over <span>"
            // spans firstTimestamp..lastTimestamp, not the
            // creation age twice (#120).
            let last_ts = event
                .last_seen()
                .and_then(crate::resource::parse_rfc3339_unix);
            let first_ts = e
                .get("firstTimestamp")
                .and_then(|v| v.as_str())
                .and_then(crate::resource::parse_rfc3339_unix);
            let age = match last_ts {
                Some(ts) => crate::resource::format_age(now - ts),
                None => crate::resource::obj_age(e, now),
            };
            let last = if count > 1 {
                let span = match (first_ts, last_ts) {
                    (Some(first), Some(last)) => crate::resource::format_age(last - first),
                    _ => age.clone(),
                };
                format!("{age} (x{count} over {span})")
            } else {
                age
            };
            let (kind, name) = event.object();
            let mut row = Vec::new();
            if all_namespaces {
                row.push(obj_namespace(e).to_string());
            }
            row.extend([
                last,
                event.type_.unwrap_or("").into(),
                event.reason.unwrap_or("").into(),
                format!("{}/{}", kind.unwrap_or(""), name.unwrap_or("")),
                event.message().unwrap_or("").into(),
            ]);
            row
        })
        .collect();
    let mut headers: Vec<String> = Vec::new();
    if all_namespaces {
        headers.push("NAMESPACE".into());
    }
    headers.extend(
        ["LAST SEEN", "TYPE", "REASON", "OBJECT", "MESSAGE"]
            .iter()
            .map(|h| h.to_string()),
    );
    (headers, rows)
}

#[cfg(test)]
mod events_tests {
    use super::*;

    #[test]
    fn events_table_namespace_column_only_all_namespaces() {
        let events = vec![json!({
            "metadata": {"name": "e1", "namespace": "prod"},
            "type": "Warning", "reason": "BackOff",
            "involvedObject": {"kind": "Pod", "name": "web"},
            "message": "restarting",
            "lastTimestamp": "2026-01-01T00:00:00Z"})];
        let (headers, rows) = events_table(&events, true, 0);
        assert_eq!(headers[0], "NAMESPACE");
        assert_eq!(rows[0][0], "prod");
        assert_eq!(headers.len(), rows[0].len());
        let (headers, rows) = events_table(&events, false, 0);
        assert_eq!(headers[0], "LAST SEEN");
        assert_eq!(headers.len(), 5);
        assert_eq!(rows[0].len(), 5);
    }
}
