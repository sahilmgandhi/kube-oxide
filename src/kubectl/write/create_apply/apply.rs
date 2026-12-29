use super::*;

pub(crate) const LAST_APPLIED_ANNOTATION: &str = "kubectl.kubernetes.io/last-applied-configuration";
/// Upstream SSA/CSA default field manager (#142): objects applied
/// by real kubectl must not conflict with a `kubectl-oxide`
/// manager on first server-side apply.
pub(crate) const DEFAULT_FIELD_MANAGER: &str = "kubectl";

pub(crate) fn apply_field_manager(explicit: Option<&str>) -> String {
    explicit
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_FIELD_MANAGER)
        .to_string()
}

/// Structured apiserver Status classification: kube-rs errors
/// Debug-print `reason: "NotFound" ... code: 404`; formatted
/// errors read `Error from server (NotFound): ...`. Matching the
/// bare word would misclassify messages/names containing it.
pub(crate) fn api_error_is(error: &anyhow::Error, reason: &str, code: u16) -> bool {
    let text = error.to_string();
    text.contains(&format!("reason: \"{reason}\""))
        || text.contains(&format!("({reason})"))
        || text.contains(&format!("code: {code}"))
        || text.contains(&format!("\"code\":{code}"))
        || text.contains(&format!("\"code\": {code}"))
}

pub(crate) fn api_is_not_found(error: &anyhow::Error) -> bool {
    api_error_is(error, "NotFound", 404)
}

fn is_conflict(error: &anyhow::Error) -> bool {
    api_error_is(error, "Conflict", 409) || api_error_is(error, "AlreadyExists", 409)
}

pub(crate) fn is_conflict_or_invalid(error: &anyhow::Error) -> bool {
    is_conflict(error) || api_error_is(error, "Invalid", 422)
}

/// Incompatible apply flag combinations upstream rejects
/// (#142), plus prune requirements. Checked at parse time
/// (validate_args) and again here for direct callers.
pub(crate) fn validate_apply_combos(
    opts: &GlobalOpts,
    args: &super::typed::ApplyArgs,
) -> Result<()> {
    if args.force_conflicts && !args.server_side {
        bail!("error: --force-conflicts requires --server-side");
    }
    if args.server_side && args.force {
        bail!("error: --force cannot be used with --server-side");
    }
    if args.server_side && is_client_dry(opts) {
        bail!("error: --dry-run=client cannot be used with --server-side");
    }
    if args.all && !args.prune {
        bail!("error: --all must be used with --prune");
    }
    if !args.prune_allowlist.is_empty() && !args.prune {
        bail!("error: --prune-allowlist must be used with --prune");
    }
    if args.prune
        && !args.all
        && opts
            .selector
            .as_deref()
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
    {
        bail!("error: --prune requires a non-empty -l/--selector or --all");
    }
    if args.field_manager.as_deref() == Some("") {
        bail!("error: --field-manager must not be empty");
    }
    parse_prune_allowlist(&args.prune_allowlist)?;
    Ok(())
}

fn require_client(client: &Option<KubeClient>) -> Result<&KubeClient> {
    client.as_ref().ok_or_else(|| {
        anyhow::anyhow!("error: no kubeconfig available (only --dry-run=client works offline)")
    })
}

pub(crate) async fn cmd_apply(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Apply(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    validate_apply_combos(opts, args)?;
    if !args.args.is_empty() {
        bail!("error: unexpected argument \"{}\"", args.args[0]);
    }
    let manifests = load_manifests_or_kustomize(opts).await?;
    if manifests.is_empty() {
        bail!("error: no objects passed to apply");
    }
    // Argument/manifest validation above runs before connecting;
    // --dry-run=client previews with no kubeconfig at all.
    let client = connect_optional_client_dry(opts).await?;
    if args.prune && client.is_none() {
        bail!(
            "error: --prune requires a cluster connection (cannot list objects to prune offline)"
        );
    }
    // Preflight every manifest before mutating any: a bad kind,
    // missing name, namespace mismatch, or non-object annotations
    // in document N must not leave documents 1..N applied.
    let mut prepared: Vec<(ResourceDef, Option<String>, Value)> = Vec::new();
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
        if let Some(annotations) = obj.pointer("/metadata/annotations")
            && !annotations.is_object()
        {
            bail!("error: manifest metadata.annotations is not an object");
        }
        let ns = object_ns_optional(opts, client.as_ref(), &def, obj);
        prepared.push((def, ns, obj.clone()));
    }
    for (def, ns, obj) in &prepared {
        apply_one(opts, args, &client, def.clone(), ns.clone(), obj.clone()).await?;
    }
    if args.prune {
        prune_applied(require_client(&client)?, opts, args, &prepared).await?;
    }
    Ok(())
}

async fn apply_one(
    opts: &GlobalOpts,
    args: &super::typed::ApplyArgs,
    client: &Option<KubeClient>,
    def: ResourceDef,
    ns: Option<String>,
    mut obj: Value,
) -> Result<()> {
    let def = &def;
    if let Some(ns) = &ns {
        obj["metadata"]["namespace"] = Value::String(ns.clone());
    }
    let name = obj_name(&obj).to_string();
    if is_client_dry(opts) {
        // --server-side + client dry-run is rejected upstream
        // (validate_apply_combos); CSA previews offline.
        result_line(def, &obj, "configured (dry run)", opts);
        return Ok(());
    }
    let client = require_client(client)?;
    let field_manager = apply_field_manager(args.field_manager.as_deref());
    if args.server_side {
        // SSA needs no upfront GET (patch-only RBAC must work,
        // #142) and reports serverside-applied, created or not.
        // --dry-run=server rides the same path with dryRun=All
        // and force=true when --force-conflicts is set.
        let applied = server_side_apply(
            client,
            def,
            ns.as_deref(),
            &name,
            &obj,
            &field_manager,
            args.force_conflicts,
            is_server_dry(opts),
        )
        .await?;
        result_line(def, &applied, &dry_verb(opts, "serverside-applied"), opts);
        return Ok(());
    }
    // Client-side apply (including --dry-run=server, which is a
    // dry-run 3-way patch/create, never SSA, #142). Only
    // NotFound means "create"; a 403/500 must surface, not be
    // swallowed into a create that fails confusingly (#121).
    let existing = get_existing(client, def, ns.as_deref(), &name).await?;
    let existed = existing.is_some();
    match apply_one_client(
        opts,
        def,
        ns.as_deref(),
        &name,
        obj.clone(),
        existing,
        client,
        &field_manager,
    )
    .await
    {
        Ok(()) => Ok(()),
        // apply --force: the patch is attempted first; only a
        // Conflict/Invalid (e.g. immutable field) falls back to
        // delete-and-recreate (#142). Healthy objects in the same
        // bundle are never deleted.
        Err(e) if args.force && existed && !is_server_dry(opts) && is_conflict_or_invalid(&e) => {
            delete_and_recreate(opts, def, ns.as_deref(), &name, obj, client, &field_manager).await
        }
        Err(e) => Err(e),
    }
}

pub(crate) async fn get_existing(
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
) -> Result<Option<Value>> {
    match client.get(&def.gvr, ns, name).await {
        Ok(obj) => Ok(Some(obj)),
        Err(e) if api_is_not_found(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Server-side apply PATCH (also diff's merged-object dry-run).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn server_side_apply(
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
    obj: &Value,
    field_manager: &str,
    force_conflicts: bool,
    dry_run: bool,
) -> Result<Value> {
    let mut path = format!(
        "{}?fieldManager={}",
        def.gvr.object_path(ns, name),
        crate::resource::encode_segment(field_manager)
    );
    if force_conflicts {
        path.push_str("&force=true");
    }
    if dry_run {
        path.push_str("&dryRun=All");
    }
    client
        .patch_typed(
            &path,
            "application/apply-patch+yaml",
            crate::yaml::to_string(obj)?.into_bytes(),
        )
        .await
}

/// Manifest with the last-applied annotation set, as CSA sends
/// it. The annotation value is the manifest stripped of
/// server-owned fields and of any stale last-applied annotation
/// (applying an exported object must not nest annotations).
pub(crate) fn prepare_client_apply_obj(obj: &Value) -> Result<Value> {
    let mut manifest = obj.clone();
    if let Some(map) = manifest.as_object_mut() {
        map.remove("status");
    }
    if let Some(meta) = manifest.get_mut("metadata").and_then(|m| m.as_object_mut()) {
        for key in [
            "uid",
            "resourceVersion",
            "creationTimestamp",
            "generation",
            "managedFields",
            "selfLink",
        ] {
            meta.remove(key);
        }
        if let Some(ann) = meta.get_mut("annotations").and_then(|a| a.as_object_mut()) {
            ann.remove(LAST_APPLIED_ANNOTATION);
        }
    }
    let manifest_json = serde_json::to_string(&manifest)?;
    let mut obj = obj.clone();
    if !obj.get("metadata").map(|m| m.is_object()).unwrap_or(false) {
        obj["metadata"] = json!({});
    }
    if !obj
        .pointer("/metadata/annotations")
        .map(|a| a.is_object())
        .unwrap_or(false)
    {
        obj["metadata"]["annotations"] = json!({});
    }
    obj["metadata"]["annotations"][LAST_APPLIED_ANNOTATION] = Value::String(manifest_json);
    Ok(obj)
}

/// Three-way patch for a prepared CSA object against live,
/// with server-owned fields and status stripped.
pub(crate) fn client_apply_patch(prepared: &Value, current: &Value) -> Value {
    let original: Value = current
        .pointer("/metadata/annotations/kubectl.kubernetes.io~1last-applied-configuration")
        .and_then(|v| v.as_str())
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(json!({}));
    let mut patch = three_way_patch(&original, prepared, current);
    if let Some(meta) = patch.get_mut("metadata").and_then(|m| m.as_object_mut()) {
        for key in [
            "uid",
            "resourceVersion",
            "creationTimestamp",
            "generation",
            "managedFields",
            "selfLink",
        ] {
            meta.remove(key);
        }
        if meta.is_empty() {
            patch
                .as_object_mut()
                .expect("patch object")
                .remove("metadata");
        }
    }
    if let Some(map) = patch.as_object_mut() {
        map.remove("status");
    }
    patch
}

/// Built-in API groups have an OpenAPI schema, so the apiserver
/// accepts strategic merge patch; CRDs/aggregated APIs do not
/// and get the equivalent JSON merge patch (#142).
pub(crate) fn strategic_merge_supported(gvr: &Gvr) -> bool {
    matches!(
        gvr.group.as_str(),
        "" | "apps"
            | "batch"
            | "networking.k8s.io"
            | "rbac.authorization.k8s.io"
            | "autoscaling"
            | "policy"
            | "storage.k8s.io"
            | "admissionregistration.k8s.io"
            | "apiextensions.k8s.io"
            | "apiregistration.k8s.io"
            | "authentication.k8s.io"
            | "authorization.k8s.io"
            | "certificates.k8s.io"
            | "coordination.k8s.io"
            | "discovery.k8s.io"
            | "events.k8s.io"
            | "flowcontrol.apiserver.k8s.io"
            | "node.k8s.io"
            | "resource.k8s.io"
            | "scheduling.k8s.io"
            | "storagemigration.k8s.io"
    )
}

/// Send a CSA three-way patch: strategic merge patch for
/// built-ins, JSON merge patch (arrays expanded to the merged
/// list) otherwise.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_client_apply_patch(
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
    current: &Value,
    patch: &Value,
    field_manager: &str,
    dry_run: bool,
) -> Result<Value> {
    let (content_type, body) = if strategic_merge_supported(&def.gvr) {
        (
            "application/strategic-merge-patch+json",
            serde_json::to_vec(patch)?,
        )
    } else {
        (
            "application/merge-patch+json",
            serde_json::to_vec(&strategic_to_merge_patch(current, patch))?,
        )
    };
    let mut path = format!(
        "{}?fieldManager={}",
        def.gvr.object_path(ns, name),
        crate::resource::encode_segment(field_manager)
    );
    if dry_run {
        path.push_str("&dryRun=All");
    }
    client.patch_typed(&path, content_type, body).await
}

pub(crate) async fn create_client_apply(
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    prepared: Value,
    field_manager: &str,
    dry_run: bool,
) -> Result<Value> {
    let mut path = format!(
        "{}?fieldManager={}",
        def.gvr.collection_path(ns),
        crate::resource::encode_segment(field_manager)
    );
    if dry_run {
        path.push_str("&dryRun=All");
    }
    client.raw_request("POST", &path, Some(prepared)).await
}

#[allow(clippy::too_many_arguments)]
async fn apply_one_client(
    opts: &GlobalOpts,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
    obj: Value,
    existing: Option<Value>,
    client: &KubeClient,
    field_manager: &str,
) -> Result<()> {
    let prepared = prepare_client_apply_obj(&obj)?;
    let dry_run = is_server_dry(opts);
    let mut existing = existing;
    // Upstream patcher retries conflicts (re-GET, re-patch)
    // instead of failing the whole apply on a racing writer.
    for attempt in 0..5 {
        let result = match &existing {
            None => create_client_apply(client, def, ns, prepared.clone(), field_manager, dry_run)
                .await
                .map(|created| (created, "created")),
            Some(current) => {
                let patch = client_apply_patch(&prepared, current);
                if patch.as_object().map(|m| m.is_empty()).unwrap_or(false) {
                    // No-op re-apply: skip the PATCH entirely
                    // and report unchanged (#142).
                    result_line(def, current, &dry_verb(opts, "unchanged"), opts);
                    return Ok(());
                }
                send_client_apply_patch(
                    client,
                    def,
                    ns,
                    name,
                    current,
                    &patch,
                    field_manager,
                    dry_run,
                )
                .await
                .map(|patched| (patched, "configured"))
            }
        };
        match result {
            Ok((object, verb)) => {
                result_line(def, &object, &dry_verb(opts, verb), opts);
                return Ok(());
            }
            Err(e) if is_conflict(&e) && !dry_run && attempt < 4 => {
                existing = get_existing(client, def, ns, name).await?;
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!("conflict retry loop returns on last attempt")
}

/// Wait until GET returns NotFound (only 404 counts; other
/// errors surface instead of being read as "deleted", #142).
pub(crate) async fn wait_for_not_found(
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
) -> Result<()> {
    for _ in 0..120 {
        match client.get(&def.gvr, ns, name).await {
            Ok(_) => {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            Err(e) if api_is_not_found(&e) => return Ok(()),
            Err(e) => return Err(e),
        }
    }
    bail!(
        "error: timed out waiting for {}/{} to be deleted",
        def.kind.to_lowercase(),
        name
    )
}

/// Delete with grace period 0 (upstream apply/replace --force).
pub(crate) async fn force_delete(
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
) -> Result<()> {
    client
        .raw_request(
            "DELETE",
            &def.gvr.object_path(ns, name),
            Some(json!({
                "kind": "DeleteOptions", "apiVersion": "v1",
                "gracePeriodSeconds": 0, "propagationPolicy": "Background"
            })),
        )
        .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn delete_and_recreate(
    opts: &GlobalOpts,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
    obj: Value,
    client: &KubeClient,
    field_manager: &str,
) -> Result<()> {
    match force_delete(client, def, ns, name).await {
        Ok(()) => {}
        Err(e) if api_is_not_found(&e) => {}
        Err(e) => return Err(e),
    }
    wait_for_not_found(client, def, ns, name).await?;
    let created = create_client_apply(
        client,
        def,
        ns,
        prepare_client_apply_obj(&obj)?,
        field_manager,
        false,
    )
    .await?;
    result_line(def, &created, "created", opts);
    Ok(())
}

/// Upstream default prune allowlist (group, version, kind,
/// resource) from `kubectl/pkg/util/prune` (#142).
const DEFAULT_PRUNE_ALLOWLIST: &[(&str, &str, &str, &str)] = &[
    ("", "v1", "ConfigMap", "configmaps"),
    ("", "v1", "Endpoints", "endpoints"),
    ("", "v1", "PersistentVolumeClaim", "persistentvolumeclaims"),
    ("", "v1", "Pod", "pods"),
    ("", "v1", "ReplicationController", "replicationcontrollers"),
    ("", "v1", "Secret", "secrets"),
    ("", "v1", "Service", "services"),
    ("apps", "v1", "DaemonSet", "daemonsets"),
    ("apps", "v1", "Deployment", "deployments"),
    ("apps", "v1", "ReplicaSet", "replicasets"),
    ("apps", "v1", "StatefulSet", "statefulsets"),
    ("batch", "v1", "Job", "jobs"),
    ("batch", "v1", "CronJob", "cronjobs"),
    ("networking.k8s.io", "v1", "Ingress", "ingresses"),
];

/// Is this GVR in upstream's default prune allowlist? Group and
/// resource must both match: a CRD named `deployments` in
/// another group is not a Deployment and must not be pruned.
pub(crate) fn prune_allowlisted(gvr: &Gvr) -> bool {
    DEFAULT_PRUNE_ALLOWLIST
        .iter()
        .any(|(group, _version, _kind, resource)| gvr.group == *group && gvr.resource == *resource)
}

/// Parse `--prune-allowlist` values: comma-separated
/// `group/version/kind` entries (`core` = core group),
/// repeatable like upstream.
pub(crate) fn parse_prune_allowlist(values: &[String]) -> Result<Vec<(String, String, String)>> {
    let mut out = Vec::new();
    for value in values {
        for entry in value.split(',') {
            let entry = entry.trim();
            let parts: Vec<&str> = entry.split('/').collect();
            if parts.len() != 3 || parts.iter().any(|p| p.trim().is_empty()) {
                bail!(
                    "error: invalid --prune-allowlist entry \"{entry}\" (want group/version/kind, e.g. core/v1/ConfigMap)"
                );
            }
            let group = if parts[0] == "core" {
                String::new()
            } else {
                parts[0].to_string()
            };
            out.push((group, parts[1].to_string(), parts[2].to_string()));
        }
    }
    Ok(out)
}

/// Only objects previously created by `kubectl apply` (carrying
/// the last-applied annotation) may be pruned (#142): Helm-,
/// controller-, and imperatively-created objects sharing the
/// selector are never deleted.
pub(crate) fn has_last_applied(obj: &Value) -> bool {
    obj.pointer("/metadata/annotations/kubectl.kubernetes.io~1last-applied-configuration")
        .and_then(|v| v.as_str())
        .map(|s| !s.is_empty())
        .unwrap_or(false)
}

/// Prune eligibility: CSA objects carry last-applied; SSA
/// objects do not, so `--server-side --prune` must recognize
/// the apply field manager in managedFields instead of
/// silently pruning nothing.
pub(crate) fn prune_eligible(obj: &Value, server_side: bool, field_manager: &str) -> bool {
    if has_last_applied(obj) {
        return true;
    }
    server_side
        && obj
            .pointer("/metadata/managedFields")
            .and_then(|v| v.as_array())
            .is_some_and(|fields| {
                fields.iter().any(|f| {
                    f.get("manager").and_then(|v| v.as_str()) == Some(field_manager)
                        && f.get("operation").and_then(|v| v.as_str()) == Some("Apply")
                })
            })
}

pub(crate) async fn prune_applied(
    client: &KubeClient,
    opts: &GlobalOpts,
    args: &super::typed::ApplyArgs,
    prepared: &[(ResourceDef, Option<String>, Value)],
) -> Result<()> {
    // Keep set + visited namespaces from the applied objects.
    // Keep keys ignore version: an object applied as
    // batch/v1beta1 must not be pruned by the batch/v1 scan.
    let mut keep: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut visited: Vec<String> = Vec::new();
    for (def, ns, obj) in prepared {
        keep.insert(format!(
            "{}/{}/{}/{}",
            def.gvr.group,
            def.gvr.resource,
            ns.clone().unwrap_or_default(),
            obj_name(obj)
        ));
        if let Some(ns) = ns
            && !visited.contains(ns)
        {
            visited.push(ns.clone());
        }
    }
    if visited.is_empty() {
        // Only cluster-scoped manifests: prune namespaced kinds
        // in the flag/context namespace, like upstream's
        // visitedNamespaces seeding.
        visited.push(
            opts.namespace
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if client.default_namespace.is_empty() {
                        "default".into()
                    } else {
                        client.default_namespace.clone()
                    }
                }),
        );
    }
    // Scan every allowlisted kind, not just kinds still present
    // in the manifests: deleting the last Deployment/Ingress
    // from a directory must prune the orphan (#142).
    let allowlist: Vec<(String, String, String)> = if args.prune_allowlist.is_empty() {
        DEFAULT_PRUNE_ALLOWLIST
            .iter()
            .map(|(g, v, k, _)| (g.to_string(), v.to_string(), k.to_string()))
            .collect()
    } else {
        parse_prune_allowlist(&args.prune_allowlist)?
    };
    let mut discovered: Option<Vec<(Gvr, bool, String)>> = None;
    let mut scanned: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (group, version, kind) in &allowlist {
        let def = match registry()
            .into_iter()
            .find(|d| d.kind == *kind && d.gvr.group == *group && d.gvr.version == *version)
        {
            Some(def) => def,
            None => {
                if discovered.is_none() {
                    discovered = Some(client.discover().await.unwrap_or_default());
                }
                match discovered
                    .as_ref()
                    .expect("discovered")
                    .iter()
                    .find(|(gvr, _, k)| k == kind && gvr.group == *group && gvr.version == *version)
                {
                    Some((gvr, namespaced, k)) => ResourceDef {
                        kind: k.clone(),
                        namespaced: *namespaced,
                        aliases: &[],
                        gvr: gvr.clone(),
                    },
                    None => {
                        eprintln!(
                            "warning: skipping prune for {kind} (no matches for kind \"{kind}\" in version \"{}/{version}\")",
                            if group.is_empty() { "core" } else { group }
                        );
                        continue;
                    }
                }
            }
        };
        if args.prune_allowlist.is_empty() && !prune_allowlisted(&def.gvr) {
            eprintln!(
                "warning: skipping prune for {} (not in allowlist)",
                def.gvr.resource
            );
            continue;
        }
        let namespaces: Vec<Option<String>> = if def.namespaced {
            visited.iter().cloned().map(Some).collect()
        } else {
            vec![None]
        };
        for ns in namespaces {
            let scan_key = format!(
                "{}/{}/{}/{}",
                def.gvr.group,
                def.gvr.version,
                def.gvr.resource,
                ns.clone().unwrap_or_default()
            );
            if !scanned.insert(scan_key) {
                continue;
            }
            let listed = match opts.selector.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(selector) => {
                    client
                        .list_label_selector(&def.gvr, ns.as_deref(), selector)
                        .await
                }
                None => client.list(&def.gvr, ns.as_deref()).await,
            };
            let objects = match listed {
                Ok(objects) => filter_objects(opts, objects),
                // Kind not served by this cluster: nothing to prune.
                Err(e) if api_is_not_found(&e) => continue,
                Err(e) => return Err(e),
            };
            for obj in objects {
                let key = format!(
                    "{}/{}/{}/{}",
                    def.gvr.group,
                    def.gvr.resource,
                    obj_namespace(&obj),
                    obj_name(&obj)
                );
                if keep.contains(&key)
                    || !prune_eligible(
                        &obj,
                        args.server_side,
                        &apply_field_manager(args.field_manager.as_deref()),
                    )
                {
                    continue;
                }
                let delete_ns = if def.namespaced {
                    Some(obj_namespace(&obj))
                } else {
                    None
                };
                if is_server_dry(opts) {
                    client
                        .raw_request(
                            "DELETE",
                            &format!(
                                "{}?dryRun=All",
                                def.gvr.object_path(delete_ns, obj_name(&obj))
                            ),
                            Some(json!({
                                "kind": "DeleteOptions", "apiVersion": "v1",
                                "propagationPolicy": "Background", "dryRun": ["All"]
                            })),
                        )
                        .await?;
                    opts.emit(&format!(
                        "{}/{} pruned (dry run)",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(obj_name(&obj))
                    ));
                } else if is_client_dry(opts) {
                    opts.emit(&format!(
                        "{}/{} pruned (dry run)",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(obj_name(&obj))
                    ));
                } else {
                    client.delete(&def.gvr, delete_ns, obj_name(&obj)).await?;
                    opts.emit(&format!(
                        "{}/{} pruned",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(obj_name(&obj))
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(crate) async fn cmd_replace(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Replace(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let manifests = load_manifests_async(opts).await?;
    if manifests.is_empty() {
        bail!("error: no objects passed to replace");
    }
    let client = connect_optional_client_dry(opts).await?;
    let force = args.force;
    // Preflight every manifest before replacing any (a nameless
    // or unknown-kind document N must not leave 1..N replaced,
    // and --force must never delete an unnamed object).
    let mut prepared: Vec<(ResourceDef, Option<String>, Value)> = Vec::new();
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
        prepared.push((def, ns, obj.clone()));
    }
    for (def, ns, mut obj) in prepared {
        if let Some(ns) = &ns {
            obj["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let name = obj_name(&obj).to_string();
        if is_client_dry(opts) {
            result_line(&def, &obj, "replaced (dry run)", opts);
            continue;
        }
        // Non-client-dry paths always have a client
        // (connect_optional_client_dry guarantees it).
        let Some(client) = client.as_ref() else {
            bail!("error: no kubeconfig available (only --dry-run=client works offline)");
        };
        // Server dry-run validates via a dry PUT even for --force:
        // a dry delete+create would either persist nothing to create
        // against or fail AlreadyExists on the live object.
        if force && !is_server_dry(opts) {
            // Surface RBAC/delete failures instead of masking
            // them as AlreadyExists on the create (#121), then
            // wait for the object to actually disappear (grace
            // period/finalizers) before recreating (#142):
            // creating into a Terminating object fails
            // AlreadyExists and leaves it deleted.
            match force_delete(client, &def, ns.as_deref(), &name).await {
                Ok(()) => {}
                Err(e) if api_is_not_found(&e) => {}
                Err(e) => return Err(e),
            }
            wait_for_not_found(client, &def, ns.as_deref(), &name).await?;
            let created = client.create(&def.gvr, ns.as_deref(), obj).await?;
            result_line(&def, &created, "replaced", opts);
            continue;
        }
        match client.get(&def.gvr, ns.as_deref(), &name).await {
            Ok(existing) => {
                if let Some(rv) = crate::types::KubeObject::parse(&existing)
                    .metadata
                    .resource_version
                {
                    obj["metadata"]["resourceVersion"] = Value::String(rv.to_string());
                }
            }
            Err(e) if api_is_not_found(&e) => {}
            Err(e) => return Err(e),
        }
        let replaced = replace_maybe_dry(opts, client, &def, ns.as_deref(), &name, obj).await?;
        result_line(&def, &replaced, &dry_verb(opts, "replaced"), opts);
    }
    Ok(())
}
