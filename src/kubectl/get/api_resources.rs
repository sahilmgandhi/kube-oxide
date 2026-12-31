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
        Some(o @ ("yaml" | "kyaml")) => {
            print!(
                "{}",
                crate::yaml::to_output(
                    o,
                    &api_resources_value(&discovered, args, opts.sort_by.as_deref())
                )?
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
        Some(o @ ("yaml" | "kyaml")) => {
            print!("{}", crate::yaml::to_output(o, &version_value(server))?)
        }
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

/// `--for`/`--types` predicate shared by the initial list and
/// every streamed watch event (#146): a streamed event that
/// would have been filtered out of the list must not print.
struct EventFilter {
    /// (input type, resolved Kind, name)
    for_object: Option<(String, String, String)>,
    types: Vec<String>,
}

impl EventFilter {
    fn matches(&self, opts: &GlobalOpts, event: &Value) -> bool {
        if filter_objects(opts, vec![event.clone()]).is_empty() {
            return false;
        }
        if let Some((input, resolved, name)) = &self.for_object {
            let (kind, event_name) = crate::resource::event_object(event);
            if event_name != Some(name.as_str())
                || !kind.is_some_and(|k| {
                    k.eq_ignore_ascii_case(resolved) || k.eq_ignore_ascii_case(input)
                })
            {
                return false;
            }
        }
        self.types.is_empty()
            || t::Event::parse(event)
                .and_then(|ev| ev.type_)
                .is_some_and(|ty| self.types.iter().any(|w| w.eq_ignore_ascii_case(ty)))
    }
}

/// `-o json|yaml` rendering for events (#146): the initial
/// list is a `v1 List`, each streamed watch event is the single
/// Event object — never the table form. `None` for other
/// output modes, which keep their existing printers.
pub(crate) fn events_structured_output(
    opts: &GlobalOpts,
    def: &ResourceDef,
    events: &[Value],
    single: bool,
) -> Result<Option<String>> {
    let Some(output @ ("json" | "yaml")) = opts.output.as_deref() else {
        return Ok(None);
    };
    let filled: Vec<FilledItem> = events
        .iter()
        .map(|obj| FilledItem::new(def, obj, !opts.show_managed_fields))
        .collect();
    let text = if output == "json" {
        json_items_string(&filled, single)?
    } else {
        yaml_items_string(&filled, single)?
    };
    let text = if color_enabled() {
        if output == "json" {
            colorize_json(&text, true)
        } else {
            colorize_yaml(&text, true)
        }
    } else {
        text
    };
    Ok(Some(if text.ends_with('\n') {
        text
    } else {
        format!("{text}\n")
    }))
}

/// Print events in the requested format, initial list
/// (`single=false`) or one streamed watch event
/// (`single=true`). Table/wide keep the events table; every
/// other `-o` format goes through the generic printer (#146).
fn print_events(
    opts: &GlobalOpts,
    def: &ResourceDef,
    events: &[Value],
    single: bool,
    no_headers: bool,
) -> Result<()> {
    if let Some(text) = events_structured_output(opts, def, events, single)? {
        print!("{text}");
        return Ok(());
    }
    match opts.output.as_deref() {
        None | Some("wide") => {
            let (headers, rows) = events_table(events, opts.all_namespaces, now_unix());
            print_table(&headers, &rows, no_headers);
            Ok(())
        }
        Some(_) => print_objects(opts, def, events, single),
    }
}

pub(crate) async fn cmd_events(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Events(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let gvr = Gvr::new("", "v1", "events");
    let def = ResourceDef {
        gvr: gvr.clone(),
        kind: "Event".into(),
        namespaced: true,
        aliases: &[],
    };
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
    // --for TYPE/NAME: resolve shortnames/plurals to Kind (#146).
    let for_object = match &args.for_object {
        Some(for_object) => {
            let (kind, name) = for_object
                .split_once('/')
                .filter(|(kind, name)| !kind.is_empty() && !name.is_empty())
                .ok_or_else(|| anyhow::anyhow!("error: --for must be TYPE/NAME"))?;
            let resolved = resolve_def(&client, kind)
                .await
                .map(|d| d.kind)
                .unwrap_or_else(|_| kind.to_string());
            Some((kind.to_string(), resolved, name.to_string()))
        }
        None => None,
    };
    let filter = EventFilter {
        for_object,
        types: args
            .types
            .as_deref()
            .map(|types| types.split(',').map(|t| t.trim().to_string()).collect())
            .unwrap_or_default(),
    };
    // Collection resourceVersion (not the newest filtered
    // item's): watching from a filtered item replays events
    // already shown, and from "0" replays everything (#146).
    // Push --for/--types/label selector to the apiserver as
    // field/label selectors; client filter still re-checks.
    let mut field_terms: Vec<String> = Vec::new();
    if let Some((_, _, name)) = &filter.for_object {
        // Name only: kind case in stored events is canonical
        // Kind, but an unresolved --for type may not be.
        field_terms.push(format!("involvedObject.name={name}"));
    }
    if filter.types.len() == 1 {
        // Canonical case: apiserver field match is exact.
        let ty = &filter.types[0];
        let canon = if ty.eq_ignore_ascii_case("warning") {
            "Warning"
        } else if ty.eq_ignore_ascii_case("normal") {
            "Normal"
        } else {
            ty.as_str()
        };
        field_terms.push(format!("type={canon}"));
    }
    if let Some(fs) = opts
        .field_selector
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        field_terms.push(fs.to_string());
    }
    let field_selector = (!field_terms.is_empty()).then(|| field_terms.join(","));
    let (listed, list_rv) = client
        .list_with_rv_selectors(
            &gvr,
            ns,
            opts.selector.as_deref(),
            field_selector.as_deref(),
        )
        .await?;
    let mut events: Vec<Value> = listed
        .into_iter()
        .filter(|e| filter.matches(opts, e))
        .collect();
    // Sort by last seen (lastTimestamp/eventTime), not creation.
    events.sort_by(|a, b| {
        let ta = crate::resource::event_last_seen(a).unwrap_or("");
        let tb = crate::resource::event_last_seen(b).unwrap_or("");
        ta.cmp(tb)
    });
    print_events(opts, &def, &events, false, opts.no_headers)?;
    if !opts.watch {
        return Ok(());
    }
    let rv = rv_or_max_item(&events, list_rv);
    watch_events(
        &client,
        opts,
        &def,
        ns,
        &filter,
        rv,
        field_selector.as_deref(),
    )
    .await
}

/// Stream new events as they arrive, in the same format and
/// under the same filters as the initial list (#146).
/// Reconnect like `get -w`: server timeouts resume from the
/// last seen resourceVersion, 410/expired relists for a
/// fresh one without re-printing, and a watch that only
/// ever fails gives up instead of looping forever.
async fn watch_events(
    client: &KubeClient,
    opts: &GlobalOpts,
    def: &ResourceDef,
    ns: Option<&str>,
    filter: &EventFilter,
    mut rv: String,
    field_selector: Option<&str>,
) -> Result<()> {
    let gvr = &def.gvr;
    let mut failures = 0u32;
    loop {
        let stream = match client
            .watch_stream_selectors(gvr, ns, &rv, opts.selector.as_deref(), field_selector)
            .await
        {
            Ok(stream) => stream,
            Err(e) => {
                failures += 1;
                if failures > 20 {
                    return Err(e);
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                let (items, fresh) = client
                    .list_with_rv_selectors(gvr, ns, opts.selector.as_deref(), field_selector)
                    .await?;
                rv = rv_or_max_item(&items, fresh);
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
                        "error: events watch failed: {}",
                        crate::ui::clean_text(&message)
                    );
                }
                WatchLine::Object(obj) => {
                    progress = true;
                    if let Some(new_rv) = obj
                        .pointer("/metadata/resourceVersion")
                        .and_then(|v| v.as_str())
                    {
                        rv = new_rv.to_string();
                    }
                    if !filter.matches(opts, &obj) {
                        continue;
                    }
                    // YAML documents need a separator between
                    // the initial List and each streamed Event.
                    if opts.output.as_deref() == Some("yaml") {
                        println!("---");
                    }
                    print_events(opts, def, &[obj], true, true)?;
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                }
                WatchLine::Ignore => {}
            }
        }
        if progress {
            failures = 0;
        } else {
            failures += 1;
            if failures > 20 {
                bail!("error: events watch failed: too many reconnects");
            }
        }
        if relist {
            let (items, fresh) = client
                .list_with_rv_selectors(gvr, ns, opts.selector.as_deref(), field_selector)
                .await?;
            rv = rv_or_max_item(&items, fresh);
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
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

    #[test]
    fn issue_146_events_watch_json_yaml_output() {
        let def = ResourceDef {
            gvr: Gvr::new("", "v1", "events"),
            kind: "Event".into(),
            namespaced: true,
            aliases: &[],
        };
        let events = vec![json!({
            "apiVersion": "v1", "kind": "Event",
            "metadata": {"name": "e1", "namespace": "prod"},
            "type": "Warning", "reason": "BackOff",
            "involvedObject": {"kind": "Pod", "name": "web"},
            "message": "restarting"})];
        let mut opts = GlobalOpts {
            watch: true,
            output: Some("json".into()),
            ..Default::default()
        };
        let initial = events_structured_output(&opts, &def, &events, false)
            .unwrap()
            .unwrap();
        let parsed: Value = serde_json::from_str(&initial).unwrap();
        assert_eq!(parsed["kind"], "List");
        assert_eq!(parsed["items"][0]["metadata"]["name"], "e1");
        let streamed = events_structured_output(&opts, &def, &events, true)
            .unwrap()
            .unwrap();
        let parsed: Value = serde_json::from_str(&streamed).unwrap();
        assert_eq!(parsed["kind"], "Event");
        assert_eq!(parsed["metadata"]["name"], "e1");

        opts.output = Some("yaml".into());
        let initial = events_structured_output(&opts, &def, &events, false)
            .unwrap()
            .unwrap();
        assert!(initial.contains("kind: List"), "{initial}");
        let streamed = events_structured_output(&opts, &def, &events, true)
            .unwrap()
            .unwrap();
        assert!(streamed.contains("kind: Event"), "{streamed}");
        assert!(!streamed.contains("LAST SEEN"), "{streamed}");

        // Streamed events obey the same --for/--types filter
        // as the initial list.
        let filter = EventFilter {
            for_object: Some(("po".into(), "Pod".into(), "web".into())),
            types: vec!["warning".into()],
        };
        assert!(filter.matches(&opts, &events[0]));
        let mut other = events[0].clone();
        other["involvedObject"]["name"] = json!("api");
        assert!(!filter.matches(&opts, &other));
        let mut normal = events[0].clone();
        normal["type"] = json!("Normal");
        assert!(!filter.matches(&opts, &normal));
    }
}
