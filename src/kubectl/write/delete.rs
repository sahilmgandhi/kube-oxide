// SPDX-License-Identifier: Apache-2.0
//! delete command (split from write.rs, #33).

use super::*;

/// Namespace for deleting one listed object (#67): cluster-scoped
/// objects have no namespace — `Some("")` would build
/// `/namespaces//<resource>/<name>` and 404. Namespaced objects use
/// their own namespace (correct under `-A`), falling back to the
/// requested scope if the object somehow omits it.
pub(crate) fn delete_target_namespace(
    def: &ResourceDef,
    obj: &Value,
    fallback: Option<&str>,
) -> Option<String> {
    if !def.namespaced {
        return None;
    }
    let ns = obj_namespace(obj);
    if ns.is_empty() {
        fallback.map(|s| s.to_string())
    } else {
        Some(ns.to_string())
    }
}

/// `--grace-period` must be a non-negative integer and must be
/// honored on a real delete, not silently dropped (only the
/// server-dry-run path used to send it). `--force` means grace 0.
pub(crate) fn parse_delete_grace(
    grace: Option<&str>,
    force: bool,
    now: bool,
) -> Result<Option<i64>> {
    if now && grace.is_some() {
        bail!("error: --now and --grace-period cannot be specified together");
    }
    let parsed = match grace {
        Some(value) => {
            let secs: i64 = value
                .parse()
                .map_err(|_| anyhow::anyhow!("error: invalid --grace-period value \"{value}\""))?;
            if secs < 0 {
                bail!("error: --grace-period must be >= 0");
            }
            Some(secs)
        }
        None => None,
    };
    // #143 upstream: --force is the only grace-0 path; --now and
    // bare --grace-period=0 map to 1s so kubelet termination is
    // not bypassed. --force with a positive grace errors.
    if force {
        if parsed.is_some_and(|s| s > 0) {
            bail!("error: --force and --grace-period cannot be specified together");
        }
        return Ok(Some(0));
    }
    if now || parsed == Some(0) {
        return Ok(Some(1));
    }
    Ok(parsed)
}

/// Group delete positionals by type: `pod a b`, `pod/a svc/b`,
/// `pod,svc` (with --all/selector), and mixes. A bare token after
/// a type is a name of that type; a `type/name` token switches type.
pub(crate) fn delete_positional_groups(positional: &[String]) -> Vec<(String, Vec<String>)> {
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    for arg in positional {
        if let Some((ty, name)) = arg.split_once('/') {
            if let Some(existing) = groups.iter_mut().find(|(t, _)| t == ty) {
                existing.1.push(name.to_string());
            } else {
                groups.push((ty.to_string(), vec![name.to_string()]));
            }
        } else if arg.contains(',') && groups.is_empty() {
            for ty in arg.split(',').filter(|t| !t.is_empty()) {
                groups.push((ty.to_string(), Vec::new()));
            }
        } else if let Some(last) = groups.last_mut() {
            last.1.push(arg.clone());
        } else {
            groups.push((arg.clone(), Vec::new()));
        }
    }
    groups
}

/// `-o` formats that print the deleted object itself (upstream
/// delete: json|yaml|name|go-template|jsonpath|custom-columns,
/// no wide). Anything else is rejected before any mutation,
/// even for manually built opts that bypassed parse validation.
pub(crate) fn delete_output_needs_object(output: Option<&str>) -> Result<bool> {
    match output {
        None | Some("name") => Ok(false),
        Some("json" | "yaml") => Ok(true),
        Some(other)
            if [
                "jsonpath=",
                "jsonpath-file=",
                "jsonpath-as-json=",
                "jsonpath-as-json-file=",
                "go-template=",
                "go-template-file=",
                "custom-columns=",
                "custom-columns-file=",
            ]
            .iter()
            .any(|prefix| other.starts_with(prefix) && other.len() > prefix.len()) =>
        {
            Ok(true)
        }
        Some(other) => bail!("error: output format \"{other}\" not recognized for delete"),
    }
}

/// Fetch the live object for delete -o printing. Ok(None) is an
/// --ignore-not-found miss (skip the delete entirely).
pub(super) async fn fetch_delete_object(
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
    ignore_not_found: bool,
) -> Result<Option<Value>> {
    match client.get(&def.gvr, ns, name).await {
        Ok(obj) => Ok(Some(obj)),
        Err(e)
            if ignore_not_found
                && (format!("{e}").contains("not found") || is_not_found(&format!("{e}"))) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// `--cascade` value -> DeleteOptions propagationPolicy.
/// Default (and bare `--cascade`) is background, upstream.
pub(crate) fn delete_propagation_policy(cascade: Option<&str>) -> Result<&'static str> {
    match cascade {
        None | Some("background") => Ok("Background"),
        Some("foreground") => Ok("Foreground"),
        Some("orphan") => Ok("Orphan"),
        Some(other) => {
            bail!("error: invalid --cascade value \"{other}\" (background|foreground|orphan)")
        }
    }
}

/// Effective `--wait` timeout: an explicit positive `--timeout`
/// bounds the wait; absent/`0` is upstream's "wait (nearly)
/// forever" (168h), not an immediate return.
pub(crate) fn delete_wait_timeout(timeout: Option<&str>) -> Result<std::time::Duration> {
    let secs = match timeout {
        Some(value) => crate::client::parse_duration_secs(value)
            .ok_or_else(|| anyhow::anyhow!("error: invalid --timeout value \"{value}\""))?,
        None => 0.0,
    };
    if secs <= 0.0 {
        return Ok(std::time::Duration::from_secs(168 * 3600));
    }
    std::time::Duration::try_from_secs_f64(secs)
        .map_err(|_| anyhow::anyhow!("error: invalid --timeout value"))
}

/// `--wait` (default true): poll each deleted object until it
/// is gone (NotFound, or recreated under a different UID),
/// like upstream's IsDeleted wait. A Forbidden/MethodNotAllowed
/// poll does not fail the delete (upstream: the caller may
/// delete without being allowed to watch the result); any
/// other poll error does. Timeout names the first survivor.
pub(super) async fn wait_for_deleted(
    client: &KubeClient,
    targets: &[(ResourceDef, Option<String>, String, String)],
    timeout: std::time::Duration,
) -> Result<()> {
    let deadline = std::time::Instant::now()
        .checked_add(timeout)
        .unwrap_or_else(std::time::Instant::now);
    let mut remaining: Vec<&(ResourceDef, Option<String>, String, String)> =
        targets.iter().collect();
    loop {
        let mut still: Vec<&(ResourceDef, Option<String>, String, String)> = Vec::new();
        for target in remaining {
            let (def, ns, name, uid) = target;
            let delete_ns = ns.as_deref().filter(|s| !s.is_empty());
            match client.get(&def.gvr, delete_ns, name).await {
                Ok(obj) => {
                    let live_uid = crate::types::KubeObject::parse(&obj)
                        .metadata
                        .uid
                        .unwrap_or("");
                    if uid.is_empty() || live_uid.is_empty() || live_uid == uid {
                        still.push(target);
                    }
                    // Different UID: the deleted object is gone
                    // and a new one took the name.
                }
                Err(e) => {
                    let msg = format!("{e}");
                    if msg.contains("NotFound")
                        || msg.contains("code: 404")
                        || msg.contains("404 Not Found")
                        || msg.contains("Forbidden")
                        || msg.contains("code: 403")
                        || msg.contains("MethodNotAllowed")
                        || msg.contains("code: 405")
                    {
                        // Gone, or not allowed to observe it.
                    } else {
                        return Err(e);
                    }
                }
            }
        }
        remaining = still;
        if remaining.is_empty() {
            return Ok(());
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            let (def, _, name, _) = remaining[0];
            bail!(
                "error: timed out waiting for the condition on {}/{}",
                def.kind.to_lowercase(),
                crate::ui::clean_text(name)
            );
        }
        tokio::time::sleep(
            std::time::Duration::from_millis(500).min(deadline.saturating_duration_since(now)),
        )
        .await;
    }
}

pub(crate) async fn cmd_delete(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Delete(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    // Validate before connecting/deleting anything: an invalid
    // -o must never delete first and fail at print time.
    let needs_object = delete_output_needs_object(opts.output.as_deref())?;
    let grace = parse_delete_grace(args.grace_period.as_deref(), args.force, args.now)?;
    let propagation_policy = delete_propagation_policy(args.cascade.as_deref())?;
    let wait_timeout = delete_wait_timeout(args.timeout.as_deref())?;
    // --wait defaults true upstream; dry runs never wait.
    let wait = args.wait.unwrap_or(true) && opts.dry_run.is_none();
    let manifest_source = !opts.filename.is_empty() || args.kustomize.is_some();
    let positional = positionals(&opts.rest);
    let has_selector = opts
        .selector
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
        || opts
            .field_selector
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
    if manifest_source && !positional.is_empty() {
        bail!("error: -f/--filename and resource names cannot be specified together");
    }
    if manifest_source && has_selector {
        bail!("error: -f/--filename and a selector cannot be specified together");
    }
    if manifest_source && args.all {
        bail!("error: --all and -f/--filename cannot be specified together");
    }
    // Named/-f client dry-run previews offline; selector/--all
    // listing still needs a cluster (checked below).
    let client = connect_optional_client_dry(opts).await?;
    // #143: --all/selector deletes default --ignore-not-found=true
    // upstream (objects may vanish between LIST and DELETE),
    // unless explicitly set false.
    let ignore_not_found = if (args.all || has_selector) && !opts.ignore_not_found_set {
        true
    } else {
        opts.ignore_not_found
    };
    // (def, namespace, name, already-known object). The object is
    // retained for -o json/yaml/...: selector/--all targets come
    // from a list, -f targets from the manifest; named targets
    // are fetched before deleting (below), like upstream.
    let targets = delete_targets(
        opts,
        args,
        &client,
        manifest_source,
        &positional,
        has_selector,
        needs_object,
    )
    .await?;
    let single = targets.len() == 1;
    let ctx = DeleteCtx {
        opts,
        client: &client,
        grace,
        propagation_policy,
        wait,
        ignore_not_found,
        needs_object,
        manifest_source,
        single,
    };
    let mut progress = DeleteProgress::default();
    for (def, ns, name, known) in targets {
        let target = DeleteTarget {
            def: &def,
            ns: &ns,
            name: &name,
            known: &known,
        };
        let Some(object) = delete_fetch(&ctx, &target, &progress).await? else {
            continue;
        };
        if delete_dry_run(
            opts,
            &def,
            &name,
            needs_object,
            object.clone(),
            &mut progress.deleted,
        ) {
            continue;
        }
        delete_execute(&ctx, &target, object, &mut progress).await?;
    }
    if needs_object && !progress.deleted.is_empty() {
        print_objects_mixed(opts, &progress.deleted, single)?;
    }
    // Upstream prints each deletion, then waits for all of them
    // to be gone (finalizers included) unless --wait=false.
    if wait
        && !progress.wait_targets.is_empty()
        && let Some(client) = client.as_ref()
    {
        wait_for_deleted(client, &progress.wait_targets, wait_timeout).await?;
    }
    Ok(())
}

/// Delete flags/options shared across every target in one run.
struct DeleteCtx<'a> {
    opts: &'a GlobalOpts,
    client: &'a Option<KubeClient>,
    grace: Option<i64>,
    propagation_policy: &'a str,
    wait: bool,
    ignore_not_found: bool,
    needs_object: bool,
    manifest_source: bool,
    single: bool,
}

/// One object selected for deletion, with any already-known
/// copy (from a list or manifest).
struct DeleteTarget<'a> {
    def: &'a ResourceDef,
    ns: &'a Option<String>,
    name: &'a str,
    known: &'a Option<Value>,
}

/// Deletions completed so far: objects to print for `-o`, and
/// (def, namespace, name, uid) targets `--wait` polls.
#[derive(Default)]
struct DeleteProgress {
    deleted: Vec<(ResourceDef, Value)>,
    wait_targets: Vec<(ResourceDef, Option<String>, String, String)>,
}

async fn delete_execute(
    ctx: &DeleteCtx<'_>,
    target: &DeleteTarget<'_>,
    object: Option<Value>,
    progress: &mut DeleteProgress,
) -> Result<()> {
    let (opts, client, grace, propagation_policy) =
        (ctx.opts, ctx.client, ctx.grace, ctx.propagation_policy);
    let (wait, ignore_not_found, needs_object, single) =
        (ctx.wait, ctx.ignore_not_found, ctx.needs_object, ctx.single);
    let (def, ns, name, known) = (target.def, target.ns, target.name, target.known);
    let deleted = &mut progress.deleted;
    let wait_targets = &mut progress.wait_targets;
    let Some(client) = client.as_ref() else {
        bail!("error: no kubeconfig available (only --dry-run=client works offline)");
    };
    // UID of the object being deleted (live object when
    // fetched/listed, else the DELETE response below), so
    // --wait can tell "gone" from "recreated".
    let known_uid = object
        .as_ref()
        .or(known.as_ref())
        .and_then(|obj| crate::types::KubeObject::parse(obj).metadata.uid)
        .unwrap_or("")
        .to_string();
    let result = {
        let mut body = json!({
            "kind": "DeleteOptions",
            "apiVersion": "v1",
            "propagationPolicy": propagation_policy,
        });
        if let Some(secs) = grace {
            body["gracePeriodSeconds"] = json!(secs);
        }
        if is_server_dry(opts) {
            body["dryRun"] = json!(["All"]);
        }
        // Cluster-scoped targets collected via list may carry an
        // empty namespace; never emit `namespaces//`.
        let delete_ns = ns.as_deref().filter(|s| !s.is_empty());
        let path = def.gvr.object_path(delete_ns, name);
        let path = if is_server_dry(opts) {
            format!("{path}?dryRun=All")
        } else {
            path
        };
        client.raw_request("DELETE", &path, Some(body)).await
    };
    match result {
        Ok(response) => {
            if wait {
                // Status details.uid, or the returned object's
                // metadata.uid when deletion is still pending.
                let uid = if known_uid.is_empty() {
                    let status = crate::types::Status::parse(&response);
                    status
                        .details
                        .as_ref()
                        .and_then(|d| d.uid)
                        .or(status.metadata.uid)
                        .unwrap_or("")
                        .to_string()
                } else {
                    known_uid
                };
                wait_targets.push((def.clone(), ns.clone(), name.to_string(), uid));
            }
            if needs_object {
                deleted.push((def.clone(), object.unwrap()));
            } else if opts.output.as_deref() == Some("name") {
                println!(
                    "{}/{}",
                    crate::ui::clean_text(&def.kind.to_lowercase()),
                    crate::ui::clean_text(name)
                );
            } else {
                println!(
                    "{}/{} {}",
                    crate::ui::clean_text(&def.kind.to_lowercase()),
                    crate::ui::clean_text(name),
                    dry_verb(opts, "deleted")
                );
            }
        }
        Err(e) => {
            if ignore_not_found
                && (format!("{e}").contains("not found") || is_not_found(&format!("{e}")))
            {
                return Ok(());
            }
            // Report what was already deleted before failing.
            if needs_object && !deleted.is_empty() {
                let _ = print_objects_mixed(opts, deleted, single);
            }
            return Err(e);
        }
    }
    Ok(())
}

async fn delete_targets(
    opts: &GlobalOpts,
    args: &super::typed::DeleteArgs,
    client: &Option<KubeClient>,
    manifest_source: bool,
    positional: &[String],
    has_selector: bool,
    needs_object: bool,
) -> Result<Vec<(ResourceDef, Option<String>, String, Option<Value>)>> {
    let mut targets: Vec<(ResourceDef, Option<String>, String, Option<Value>)> = Vec::new();
    if manifest_source {
        let manifests = load_manifests_or_kustomize(opts).await?;
        if manifests.is_empty() {
            bail!("error: no objects passed to delete");
        }
        for obj in &manifests {
            let def = def_for_object_optional(client.as_ref(), obj).await?;
            check_manifest_namespace(opts, &def, obj)?;
            if obj_name(obj).is_empty() {
                bail!(
                    "error: {} object has no metadata.name",
                    crate::types::KubeObject::parse(obj)
                        .kind
                        .unwrap_or("manifest")
                );
            }
            let ns = object_ns_optional(opts, client.as_ref(), &def, obj);
            targets.push((def, ns, obj_name(obj).to_string(), Some(obj.clone())));
        }
    } else if !positional.is_empty() {
        for (ty, names) in delete_positional_groups(positional) {
            let def = resolve_def_optional(client.as_ref(), &ty).await?;
            let ns = scope_ns_optional(opts, client.as_ref(), &def);
            if names.is_empty() {
                // kubectl requires --all or a selector; never delete
                // a whole collection on a bare `delete <type>`.
                if !has_selector && !args.all {
                    bail!(
                        "error: resource(s) were provided, but no name, label selector, or --all flag specified"
                    );
                }
                let Some(client) = client.as_ref() else {
                    bail!(
                        "error: --all/selector delete requires a cluster connection (cannot list objects offline)"
                    );
                };
                let objects = filter_objects(opts, client.list(&def.gvr, ns.as_deref()).await?);
                for obj in objects {
                    targets.push((
                        def.clone(),
                        delete_target_namespace(&def, &obj, ns.as_deref()),
                        obj_name(&obj).to_string(),
                        Some(obj),
                    ));
                }
            } else {
                if args.all {
                    bail!("error: --all and resource names cannot be specified together");
                }
                if has_selector {
                    // Ignoring the selector would delete the named
                    // objects even when they do not match it.
                    bail!("error: a selector and resource names cannot be specified together");
                }
                for name in names {
                    if name.is_empty() {
                        bail!("error: resource name must not be empty");
                    }
                    targets.push((def.clone(), ns.clone(), name, None));
                }
            }
        }
    }
    if targets.is_empty() {
        // #75: delete <type> -l <no-match> prints No resources found, exit 0
        if opts.selector.is_some() || opts.field_selector.is_some() || args.all {
            if needs_object {
                // Upstream prints an empty List for -o json/yaml.
                print_objects_mixed(opts, &[], false)?;
            } else if opts.output.as_deref() != Some("name") {
                println!("No resources found");
            }
            return Ok(Vec::new());
        }
        bail!("error: You must specify the type of resource to delete.");
    }
    Ok(targets)
}

async fn delete_fetch(
    ctx: &DeleteCtx<'_>,
    target: &DeleteTarget<'_>,
    progress: &DeleteProgress,
) -> Result<Option<Option<Value>>> {
    let (opts, client) = (ctx.opts, ctx.client);
    let (needs_object, manifest_source, ignore_not_found, single) = (
        ctx.needs_object,
        ctx.manifest_source,
        ctx.ignore_not_found,
        ctx.single,
    );
    let (def, ns, name, known) = (target.def, target.ns, target.name, target.known);
    let deleted = &progress.deleted;
    // Resolve the object to print before mutating: a failed
    // fetch must not leave a deleted-but-unreported object.
    // Live object when a client exists (named and -f alike;
    // the manifest is not the live object); selector/--all
    // targets already carry the listed object, and offline
    // client dry-run previews the manifest / a stub identity.
    let object = if needs_object {
        let fetched = match (&known, client.as_ref()) {
            (Some(_), Some(client)) if manifest_source => {
                Some(fetch_delete_object(client, def, ns.as_deref(), name, ignore_not_found).await)
            }
            (Some(obj), _) => Some(Ok(Some(obj.clone()))),
            (None, Some(client)) => {
                Some(fetch_delete_object(client, def, ns.as_deref(), name, ignore_not_found).await)
            }
            (None, None) => None,
        };
        match fetched {
            Some(Ok(Some(obj))) => Some(obj),
            Some(Ok(None)) => return Ok(None),
            Some(Err(e)) => {
                if !deleted.is_empty() {
                    let _ = print_objects_mixed(opts, deleted, single);
                }
                return Err(e);
            }
            None => {
                let mut stub = json!({
                    "apiVersion": if def.gvr.group.is_empty() {
                        def.gvr.version.clone()
                    } else {
                        format!("{}/{}", def.gvr.group, def.gvr.version)
                    },
                    "kind": def.kind.clone(),
                    "metadata": { "name": name },
                });
                if let Some(ns) = &ns {
                    stub["metadata"]["namespace"] = Value::String(ns.clone());
                }
                Some(stub)
            }
        }
    } else {
        None
    };
    Ok(Some(object))
}

fn delete_dry_run(
    opts: &GlobalOpts,
    def: &ResourceDef,
    name: &str,
    needs_object: bool,
    object: Option<Value>,
    deleted: &mut Vec<(ResourceDef, Value)>,
) -> bool {
    if is_client_dry(opts) {
        if needs_object {
            deleted.push((def.clone(), object.unwrap()));
        } else if opts.output.as_deref() == Some("name") {
            println!(
                "{}/{}",
                crate::ui::clean_text(&def.kind.to_lowercase()),
                crate::ui::clean_text(name)
            );
        } else {
            println!(
                "{}/{} deleted (dry run)",
                crate::ui::clean_text(&def.kind.to_lowercase()),
                crate::ui::clean_text(name)
            );
        }
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grace_and_propagation() {
        assert_eq!(parse_delete_grace(None, false, false).unwrap(), None);
        assert_eq!(
            parse_delete_grace(Some("30"), false, false).unwrap(),
            Some(30)
        );
        // #143 exact repros: --now / bare grace 0 -> 1, only
        // --force -> 0; conflicting combos error.
        assert_eq!(parse_delete_grace(None, false, true).unwrap(), Some(1));
        assert_eq!(
            parse_delete_grace(Some("0"), false, false).unwrap(),
            Some(1)
        );
        assert_eq!(parse_delete_grace(Some("0"), true, false).unwrap(), Some(0));
        assert_eq!(parse_delete_grace(None, true, false).unwrap(), Some(0));
        assert!(parse_delete_grace(Some("30"), true, false).is_err());
        assert!(parse_delete_grace(Some("0"), false, true).is_err());
        assert!(parse_delete_grace(Some("-1"), false, false).is_err());
        assert!(parse_delete_grace(Some("soon"), false, false).is_err());
        assert_eq!(delete_propagation_policy(None).unwrap(), "Background");
        assert_eq!(delete_propagation_policy(Some("orphan")).unwrap(), "Orphan");
        assert!(delete_propagation_policy(Some("sideways")).is_err());
    }

    #[test]
    fn positional_groups_mix_forms() {
        // `type/name` tokens merge into their type's group;
        // bare tokens after a type are names of that type.
        let groups = delete_positional_groups(&["pod/a".into(), "svc/b".into(), "pod/c".into()]);
        assert_eq!(
            groups,
            vec![
                ("pod".to_string(), vec!["a".to_string(), "c".to_string()]),
                ("svc".to_string(), vec!["b".to_string()]),
            ]
        );
        let groups = delete_positional_groups(&["pod".into(), "a".into(), "b".into()]);
        assert_eq!(
            groups,
            vec![("pod".to_string(), vec!["a".to_string(), "b".to_string()])]
        );
        let groups = delete_positional_groups(&["pod,svc".into()]);
        assert_eq!(groups.len(), 2);
        assert!(groups.iter().all(|(_, names)| names.is_empty()));
    }

    #[test]
    fn wait_timeout_defaults_to_nearly_forever() {
        assert_eq!(
            delete_wait_timeout(None).unwrap(),
            std::time::Duration::from_secs(168 * 3600)
        );
        assert_eq!(
            delete_wait_timeout(Some("5s")).unwrap(),
            std::time::Duration::from_secs(5)
        );
        assert!(delete_wait_timeout(Some("soon")).is_err());
    }
}
