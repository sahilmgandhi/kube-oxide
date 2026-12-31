use super::*;

/// `kubectl get -f FILE|-|DIR|URL|GLOB [-R]` / `get -k DIR`:
/// fetch the objects the manifest names from the cluster and
/// print them in the requested format; `--watch`/`--watch-only`
/// then watches exactly those objects. Namespace: the
/// manifest's own namespace wins, an explicit `-n` must match
/// it (upstream errors on a conflict rather than overriding),
/// `-n` applies when the manifest omits one, else the context
/// namespace/default.
pub(crate) async fn cmd_get_filename(
    opts: &GlobalOpts,
    args: &super::typed::GetArgs,
) -> Result<()> {
    if !args.resources.is_empty() {
        bail!("error: -f/--filename and resource names cannot be specified together");
    }
    // Read/parse the manifest before connecting: a bad file is
    // a usage error, not masked by a cluster error.
    let manifests = load_manifests_or_kustomize(opts).await?;
    if manifests.is_empty() {
        bail!("error: no objects passed to get");
    }
    let single = manifests.len() == 1;
    let client = connect(opts).await?;
    let targets = fetch_manifest_targets(&client, opts, &manifests).await?;
    if !opts.watch_only {
        // Named manifest objects all missing + --ignore-not-found:
        // upstream is silent for table output (#98).
        let suppress_empty = targets.is_empty()
            && opts.ignore_not_found
            && matches!(opts.output.as_deref(), None | Some("wide" | "name"));
        if suppress_empty {
            if opts.watch {
                watch_manifest_targets(&client, opts, &targets).await?;
            }
            return Ok(());
        }
        let items: Vec<(ResourceDef, Value)> = targets
            .iter()
            .filter(|(_, _, _, obj)| !filter_objects(opts, vec![obj.clone()]).is_empty())
            .map(|(def, _, _, obj)| (def.clone(), obj.clone()))
            .collect();
        print_objects_mixed(opts, &items, single)?;
    }
    if opts.watch {
        watch_manifest_targets(&client, opts, &targets).await?;
    }
    Ok(())
}

/// One manifest-named live object: (def, namespace, name, object).
pub(crate) type ManifestTarget = (ResourceDef, Option<String>, String, Value);

/// Preflight every manifest object (kind resolves, name present,
/// namespace conflict) before fetching any, then GET each from
/// the cluster. --ignore-not-found skips missing ones. Returns
/// (def, namespace, name, live object) unfiltered: callers apply
/// selector filtering for printing, while `--watch` still
/// watches a currently-filtered-out object for later matches.
pub(crate) async fn fetch_manifest_targets(
    client: &KubeClient,
    opts: &GlobalOpts,
    manifests: &[Value],
) -> Result<Vec<ManifestTarget>> {
    let mut targets: Vec<(ResourceDef, Option<String>, String)> = Vec::new();
    for obj in manifests {
        let def = def_for_object(client, obj).await?;
        check_manifest_namespace(opts, &def, obj)?;
        if obj_name(obj).is_empty() {
            bail!(
                "error: {} object has no metadata.name",
                t::KubeObject::parse(obj).kind.unwrap_or("manifest")
            );
        }
        let ns = object_ns(opts, client, &def, obj);
        targets.push((def, ns, obj_name(obj).to_string()));
    }
    let mut items = Vec::new();
    for (def, ns, name) in targets {
        match client.get(&def.gvr, ns.as_deref(), &name).await {
            Ok(obj) => items.push((def, ns, name, obj)),
            Err(e)
                if opts.ignore_not_found
                    && (e.to_string().contains("NotFound") || e.to_string().contains("404")) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(items)
}

pub(crate) async fn fetch_manifest_objects(
    client: &KubeClient,
    opts: &GlobalOpts,
    manifests: &[Value],
) -> Result<Vec<(ResourceDef, Value)>> {
    Ok(fetch_manifest_targets(client, opts, manifests)
        .await?
        .into_iter()
        .filter(|(_, _, _, obj)| !filter_objects(opts, vec![obj.clone()]).is_empty())
        .map(|(def, _, _, obj)| (def, obj))
        .collect())
}

/// Watch the manifest-named objects: one collection watch per
/// (type, namespace) group, events filtered to the named
/// objects (and the selector), merged in arrival order. Each
/// group reconnects on stream end and relists for a fresh
/// resourceVersion on 410/ERROR-expired — never retrying the
/// stale version, never re-printing relist items (#120).
enum WatchMsg {
    Event(ResourceDef, Vec<String>, Value),
    Error(String),
}

/// (def, namespace, names, objects) watch group.
type WatchGroup = (ResourceDef, Option<String>, Vec<String>, Vec<Value>);

pub(crate) async fn watch_manifest_targets(
    client: &KubeClient,
    opts: &GlobalOpts,
    targets: &[ManifestTarget],
) -> Result<()> {
    let groups = watch_manifest_groups(targets);
    let multiple_types = groups.len() > 1;
    let (tx, rx) = tokio::sync::mpsc::channel::<WatchMsg>(256);
    for (def, ns, names, objects) in groups {
        tokio::spawn(watch_manifest_group(
            client.clone(),
            def,
            ns,
            names,
            objects,
            tx.clone(),
        ));
    }
    drop(tx);
    watch_manifest_print(opts, multiple_types, rx).await
}

fn watch_manifest_groups(targets: &[ManifestTarget]) -> Vec<WatchGroup> {
    // Group names by (GVR, namespace), first-appearance order.
    let mut groups: Vec<WatchGroup> = Vec::new();
    for (def, ns, name, obj) in targets {
        if let Some((_, _, names, objects)) = groups
            .iter_mut()
            .find(|(d, n, _, _)| d.gvr == def.gvr && n == ns)
        {
            if !names.contains(name) {
                names.push(name.clone());
            }
            objects.push(obj.clone());
        } else {
            groups.push((
                def.clone(),
                ns.clone(),
                vec![name.clone()],
                vec![obj.clone()],
            ));
        }
    }
    groups
}

async fn watch_manifest_group(
    client: KubeClient,
    def: ResourceDef,
    ns: Option<String>,
    names: Vec<String>,
    objects: Vec<Value>,
    tx: tokio::sync::mpsc::Sender<WatchMsg>,
) {
    // Start from the collection's current
    // resourceVersion so the initial objects are not
    // replayed as ADDED; a get-only RBAC grant may
    // refuse the list, in which case the newest fetched
    // object's resourceVersion is the best available
    // starting point.
    let mut rv = match client.list_with_rv(&def.gvr, ns.as_deref()).await {
        Ok((items, rv)) => rv_or_max_item(&items, rv),
        Err(_) => rv_or_max_item(&objects, None),
    };
    let mut failures = 0u32;
    loop {
        let stream = match client.watch_stream(&def.gvr, ns.as_deref(), &rv).await {
            Ok(stream) => stream,
            Err(e) => {
                failures += 1;
                if failures > 20 {
                    let _ = tx
                        .send(WatchMsg::Error(format!(
                            "error: watch {}: {e}",
                            def.gvr.resource
                        )))
                        .await;
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                // Relist for a fresh RV; if the list is
                // refused (get-only RBAC) keep the last
                // known version — the failure cap above
                // still bounds a permanently stale watch.
                if let Ok((items, fresh)) = client.list_with_rv(&def.gvr, ns.as_deref()).await {
                    rv = rv_or_max_item(&items, fresh);
                }
                continue;
            }
        };
        let Some((relist, progress)) =
            watch_manifest_consume(stream, &def, &names, &tx, &mut rv).await
        else {
            return;
        };
        if progress {
            failures = 0;
        } else {
            failures += 1;
            if failures > 20 {
                let _ = tx
                    .send(WatchMsg::Error(format!(
                        "error: watch {}: too many reconnects",
                        def.gvr.resource
                    )))
                    .await;
                return;
            }
        }
        if relist && let Ok((items, fresh)) = client.list_with_rv(&def.gvr, ns.as_deref()).await {
            rv = rv_or_max_item(&items, fresh);
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

/// Consume one watch stream; `None` means the group task is
/// done, otherwise (relist, progress) for reconnect handling.
async fn watch_manifest_consume<S>(
    stream: S,
    def: &ResourceDef,
    names: &[String],
    tx: &tokio::sync::mpsc::Sender<WatchMsg>,
    rv: &mut String,
) -> Option<(bool, bool)>
where
    S: futures::Stream<Item = std::io::Result<String>> + Unpin,
{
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
                    *rv = new_rv;
                }
                progress = true;
            }
            WatchLine::Expired => {
                relist = true;
                break;
            }
            WatchLine::Error(message) => {
                let _ = tx
                    .send(WatchMsg::Error(format!(
                        "error: watch {}: {}",
                        def.gvr.resource,
                        crate::ui::clean_text(&message)
                    )))
                    .await;
                return None;
            }
            WatchLine::Object(obj) => {
                progress = true;
                if let Some(new_rv) = obj
                    .pointer("/metadata/resourceVersion")
                    .and_then(|v| v.as_str())
                {
                    *rv = new_rv.to_string();
                }
                if tx
                    .send(WatchMsg::Event(def.clone(), names.to_vec(), obj))
                    .await
                    .is_err()
                {
                    return None;
                }
            }
            WatchLine::Ignore => {}
        }
    }
    Some((relist, progress))
}

async fn watch_manifest_print(
    opts: &GlobalOpts,
    multiple_types: bool,
    mut rx: tokio::sync::mpsc::Receiver<WatchMsg>,
) -> Result<()> {
    let mut first = true;
    while let Some(msg) = rx.recv().await {
        let (def, names, obj) = match msg {
            WatchMsg::Event(def, names, obj) => (def, names, obj),
            WatchMsg::Error(message) => bail!("{message}"),
        };
        if !names.iter().any(|name| name == obj_name(&obj)) {
            continue;
        }
        if filter_objects(opts, vec![obj.clone()]).is_empty() {
            continue;
        }
        let mut obj = obj;
        if multiple_types && opts.output.is_none() {
            let name = obj_name(&obj).to_string();
            obj["metadata"]["name"] = Value::String(format!("{}/{name}", def.kind.to_lowercase()));
        }
        // Header once: with --watch the initial table had it;
        // with --watch-only the first event carries it.
        let mut event_opts = opts.clone();
        if !(first && opts.watch_only) {
            event_opts.no_headers = true;
        }
        first = false;
        print_objects_mixed(&event_opts, &[(def, obj)], true)?;
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
    Ok(())
}

pub(crate) async fn cmd_get(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Get(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    if let Some(chunk) = &args.chunk_size {
        // Pagination chunk size: output is identical, but an
        // invalid value must error, not be ignored (#122).
        if chunk.parse::<u64>().map(|n| n == 0).unwrap_or(true) {
            bail!("error: invalid --chunk-size value \"{chunk}\"");
        }
    }
    if let Some(raw) = &args.raw {
        // `get --raw /api/v1/...`: raw API response (#122).
        if !raw.starts_with('/') {
            bail!("error: --raw must be an absolute API path");
        }
        let client = connect(opts).await?;
        let text = client.request_text_accept(raw, "application/json").await?;
        print!("{}", crate::ui::clean_for_terminal(&text));
        if !text.ends_with('\n') {
            println!();
        }
        return Ok(());
    }
    if !opts.filename.is_empty() || args.kustomize.is_some() {
        return cmd_get_filename(opts, args).await;
    }
    if args.resources.is_empty() {
        bail!("error: You must specify the type of resource to get.");
    }
    let client = connect(opts).await?;
    // `get all` = pods, services, daemonsets, deployments, replicasets,
    // statefulsets, jobs, cronjobs (kubectl's list).
    let mut targets: Vec<(String, Vec<String>)> = Vec::new();
    for arg in &args.resources {
        if let Some((ty, name)) = arg.split_once('/') {
            // `get cm/a cm/b` is one combined table.
            if let Some(existing) = targets.iter_mut().find(|(t, _)| t == ty) {
                existing.1.push(name.to_string());
            } else {
                targets.push((ty.to_string(), vec![name.to_string()]));
            }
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
    // Plain/wide table output goes through server-side `as=Table`
    // (#54) unless the request needs full objects client-side:
    // --sort-by (arbitrary fields), --watch (event objects), or
    // selectors applied to named gets. Non-table output formats
    // (json/yaml/name/jsonpath/...) always fetch objects.
    let table_output = matches!(opts.output.as_deref(), None | Some("wide"))
        && !opts.watch
        && opts.sort_by.is_none();
    let mut state = GetRunState {
        multiple_types,
        first_type: true,
        any_objects: false,
        table_output,
        collected: Vec::new(),
    };
    for (ty, names) in &targets {
        get_target(opts, &client, ty, names, &mut state).await?;
    }
    if multiple_types
        && !opts.watch
        && matches!(opts.output.as_deref(), Some("json" | "yaml" | "kyaml"))
    {
        // One v1/List document, not one per type (#146).
        print_objects_mixed(opts, &state.collected, false)?;
    }
    if multiple_types
        && !state.any_objects
        && opts.output.is_none()
        && !opts.watch
        && !opts.ignore_not_found
    {
        eprintln!("No resources found");
    }
    Ok(())
}

/// Cross-target `get` output state: whether several types are
/// being printed, separator placement, and table mode.
struct GetRunState {
    multiple_types: bool,
    /// Nothing has been printed yet. Empty resource types do
    /// not consume this: `get all` must not emit blank-line
    /// separators for types with no rows (#106).
    first_type: bool,
    any_objects: bool,
    table_output: bool,
    collected: Vec<(ResourceDef, Value)>,
}

impl GetRunState {
    /// Whether to print a blank-line separator before a section
    /// that is about to print. Sections that print nothing
    /// neither get nor consume a separator.
    fn separator_before(&mut self, will_print: bool) -> bool {
        if !will_print || !self.multiple_types {
            return false;
        }
        let separator = !self.first_type;
        self.first_type = false;
        separator
    }
}

async fn get_target(
    opts: &GlobalOpts,
    client: &KubeClient,
    ty: &str,
    names: &[String],
    state: &mut GetRunState,
) -> Result<()> {
    let multiple_types = state.multiple_types;
    let def = resolve_def(client, ty).await?;
    let ns = scope_ns(opts, client, &def);
    let prefetched = match get_target_table(opts, client, &def, ns, names, state).await? {
        Some(prefetched) => prefetched,
        None => return Ok(()),
    };
    let mut objects = if let Some(objects) = prefetched {
        objects
    } else if names.is_empty() {
        // Both selectors to the apiserver (#146); local
        // filter_objects re-checks generically.
        client
            .list_json(
                &def.gvr,
                ns,
                opts.selector.as_deref(),
                opts.field_selector.as_deref(),
            )
            .await?
    } else {
        let mut found = Vec::new();
        for name in names {
            match client.get(&def.gvr, ns, name).await {
                Ok(obj) => found.push(obj),
                Err(e)
                    if opts.ignore_not_found
                        && (e.to_string().contains("NotFound")
                            || e.to_string().contains("404")) => {}
                Err(e) => return Err(e),
            }
        }
        found
    };
    objects = filter_objects(opts, objects);
    state.any_objects |= !objects.is_empty();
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
    }
    let suppress = !names.is_empty() && objects.is_empty() && opts.ignore_not_found;
    let will_print = !suppress
        && !opts.watch_only
        && !(multiple_types && objects.is_empty() && opts.output.is_none());
    if opts.output.is_none() && state.separator_before(will_print) {
        println!();
    }
    if will_print {
        if multiple_types
            && !opts.watch
            && matches!(opts.output.as_deref(), Some("json" | "yaml" | "kyaml"))
        {
            state
                .collected
                .extend(objects.iter().map(|o| (def.clone(), o.clone())));
        } else {
            print_objects(opts, &def, &objects, names.len() == 1)?;
        }
    }
    if opts.watch {
        watch_objects(client, opts, &def, names).await?;
    }
    Ok(())
}

async fn get_target_table(
    opts: &GlobalOpts,
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    names: &[String],
    state: &mut GetRunState,
) -> Result<Option<Option<Vec<Value>>>> {
    let (multiple_types, table_output) = (state.multiple_types, state.table_output);
    let mut prefetched: Option<Vec<Value>> = None;
    if table_output
        && (names.is_empty() || (opts.selector.is_none() && opts.field_selector.is_none()))
    {
        let outcome = if names.is_empty() {
            client
                .list_table(
                    &def.gvr,
                    ns,
                    opts.selector.as_deref(),
                    opts.field_selector.as_deref(),
                )
                .await?
        } else {
            let mut combined: Option<TableData> = None;
            let mut fallback = false;
            for name in names {
                match client.get_table(&def.gvr, ns, name).await {
                    Ok(TableResult::Table(table)) if !fallback => match &mut combined {
                        Some(acc) => acc.rows.extend(table.rows),
                        None => combined = Some(table),
                    },
                    // Server answered plain JSON for some name:
                    // refetch all names as objects below.
                    Ok(_) => fallback = true,
                    Err(e)
                        if opts.ignore_not_found
                            && (e.to_string().contains("NotFound")
                                || e.to_string().contains("404")) => {}
                    Err(e) => return Err(e),
                }
            }
            if fallback {
                let mut found = Vec::new();
                for name in names {
                    match client.get(&def.gvr, ns, name).await {
                        Ok(obj) => found.push(obj),
                        Err(e)
                            if opts.ignore_not_found
                                && (e.to_string().contains("NotFound")
                                    || e.to_string().contains("404")) => {}
                        Err(e) => return Err(e),
                    }
                }
                TableResult::Objects(found)
            } else {
                TableResult::Table(combined.unwrap_or(TableData {
                    columns: Vec::new(),
                    rows: Vec::new(),
                }))
            }
        };
        match outcome {
            TableResult::Table(table) => {
                state.any_objects |= !table.rows.is_empty();
                // Named get, all missing, --ignore-not-found:
                // upstream prints nothing at all (#81).
                let suppress = !names.is_empty() && table.rows.is_empty() && opts.ignore_not_found;
                let will_print = !suppress
                    && !(multiple_types && table.rows.is_empty() && opts.output.is_none());
                if opts.output.is_none() && state.separator_before(will_print) {
                    println!();
                }
                if will_print {
                    print_server_table(opts, def, &table, multiple_types);
                }
                return Ok(None);
            }
            // JSON fallback: render client-side below, as before.
            TableResult::Objects(objects) => prefetched = Some(objects),
        }
    }
    Ok(Some(prefetched))
}

#[cfg(test)]
mod separator_tests {
    use super::GetRunState;

    #[test]
    fn empty_types_emit_no_separator() {
        // #106: get all with empty DaemonSets/Jobs/... between
        // non-empty types prints exactly one blank line between
        // printed sections, none leading/trailing.
        let mut state = GetRunState {
            multiple_types: true,
            first_type: true,
            any_objects: false,
            table_output: true,
            collected: Vec::new(),
        };
        let separators: Vec<bool> = [true, false, false, true, false]
            .iter()
            .map(|will_print| state.separator_before(*will_print))
            .collect();
        assert_eq!(separators, [false, false, false, true, false]);
    }
}
