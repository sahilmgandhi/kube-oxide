use super::*;

fn require_client(client: &Option<KubeClient>) -> Result<&KubeClient> {
    client.as_ref().ok_or_else(|| {
        anyhow::anyhow!("error: no kubeconfig available (only --dry-run=client works offline)")
    })
}

pub(crate) async fn cmd_apply(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Apply(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let server_side = args.server_side;
    let prune = args.prune;
    if prune
        && opts
            .selector
            .as_deref()
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
    {
        bail!("error: --prune requires a non-empty -l/--selector");
    }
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
    if prune && client.is_none() {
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
    for (def, ns, obj) in prepared {
        apply_one(opts, args, &client, server_side, def, ns, obj).await?;
    }
    if prune {
        prune_applied(require_client(&client)?, opts, &manifests).await?;
    }
    Ok(())
}

async fn apply_one(
    opts: &GlobalOpts,
    args: &super::typed::ApplyArgs,
    client: &Option<KubeClient>,
    server_side: bool,
    def: ResourceDef,
    ns: Option<String>,
    mut obj: Value,
) -> Result<()> {
    let def = &def;
    if let Some(ns) = &ns {
        obj["metadata"]["namespace"] = Value::String(ns.clone());
    }
    let name = obj_name(&obj).to_string();
    if opts.dry_run.as_deref() == Some("server") {
        let fm = args
            .field_manager
            .clone()
            .unwrap_or_else(|| "kubectl-oxide".into());
        let path = format!(
            "{}?fieldManager={}&dryRun=All",
            def.gvr.object_path(ns.as_deref(), &name),
            crate::resource::encode_segment(&fm)
        );
        let applied = require_client(client)?
            .patch_typed(
                &path,
                "application/apply-patch+yaml",
                crate::yaml::to_string(&obj)?.into_bytes(),
            )
            .await?;
        result_line(def, &applied, "configured (dry run)", opts);
        return Ok(());
    }
    if opts.dry_run.is_some() {
        result_line(def, &obj, "configured (dry run)", opts);
        return Ok(());
    }
    let client = require_client(client)?;
    // Only NotFound means "create"; a 403/500 must surface, not
    // be swallowed into a create that fails confusingly (#121).
    let existing = match client.get(&def.gvr, ns.as_deref(), &name).await {
        Ok(obj) => Some(obj),
        Err(e) if e.to_string().contains("NotFound") || e.to_string().contains("404") => None,
        Err(e) => return Err(e),
    };
    if server_side {
        let force = if args.force_conflicts {
            "&force=true"
        } else {
            ""
        };
        let fm = args
            .field_manager
            .clone()
            .unwrap_or_else(|| "kubectl-oxide".into());
        let path = format!(
            "{}?fieldManager={}{force}",
            def.gvr.object_path(ns.as_deref(), &name),
            crate::resource::encode_segment(&fm)
        );
        let applied = client
            .patch_typed(
                &path,
                "application/apply-patch+yaml",
                crate::yaml::to_string(&obj)?.into_bytes(),
            )
            .await?;
        result_line(
            def,
            &applied,
            if existing.is_some() {
                "configured"
            } else {
                "created"
            },
            opts,
        );
        return Ok(());
    }
    if args.force && existing.is_some() {
        // apply --force: delete and recreate (immutable-field
        // changes), surfacing delete errors (#122).
        client.delete(&def.gvr, ns.as_deref(), &name).await?;
        // Wait briefly for the name to free up.
        for _ in 0..60 {
            match client.get(&def.gvr, ns.as_deref(), &name).await {
                Ok(_) => {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
                Err(_) => break,
            }
        }
        let mut obj = obj;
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
        obj["metadata"]["annotations"]["kubectl.kubernetes.io/last-applied-configuration"] =
            Value::String(serde_json::to_string(&obj)?);
        let created = client.create(&def.gvr, ns.as_deref(), obj).await?;
        result_line(def, &created, "created", opts);
        return Ok(());
    }
    apply_one_client(opts, def, ns.as_deref(), &name, obj, existing, client).await
}

async fn apply_one_client(
    opts: &GlobalOpts,
    def: &ResourceDef,
    ns: Option<&str>,
    name: &str,
    mut obj: Value,
    existing: Option<Value>,
    client: &KubeClient,
) -> Result<()> {
    // Client-side apply: three-way merge against the
    // last-applied-configuration annotation, like kubectl.
    let manifest_json = serde_json::to_string(&obj)?;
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
    obj["metadata"]["annotations"]["kubectl.kubernetes.io/last-applied-configuration"] =
        Value::String(manifest_json);
    match existing {
        None => {
            let created = client.create(&def.gvr, ns, obj).await?;
            result_line(def, &created, "created", opts);
        }
        Some(current) => {
            let original: Value = current
                .pointer("/metadata/annotations/kubectl.kubernetes.io~1last-applied-configuration")
                .and_then(|v| v.as_str())
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or(json!({}));
            let mut patch = three_way_patch(&original, &obj, &current);
            // Never patch server-owned fields.
            if let Some(meta) = patch.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                for key in [
                    "uid",
                    "resourceVersion",
                    "creationTimestamp",
                    "generation",
                    "managedFields",
                ] {
                    meta.remove(key);
                }
            }
            if let Some(map) = patch.as_object_mut() {
                map.remove("status");
            }
            let patched = client.merge_patch(&def.gvr, ns, name, patch).await?;
            result_line(def, &patched, "configured", opts);
        }
    }
    Ok(())
}

/// Prune allowlist by group+resource: a CRD that happens to be
/// named `deployments` in another group is not a Deployment and
/// must not be pruned.
pub(crate) fn prune_allowlisted(gvr: &Gvr) -> bool {
    matches!(
        (gvr.group.as_str(), gvr.resource.as_str()),
        (
            "",
            "configmaps" | "services" | "persistentvolumeclaims" | "serviceaccounts"
        ) | (
            "apps",
            "deployments" | "daemonsets" | "statefulsets" | "replicasets"
        ) | ("batch", "jobs" | "cronjobs")
            | ("networking.k8s.io", "ingresses" | "networkpolicies")
            | ("rbac.authorization.k8s.io", "roles" | "rolebindings")
            | ("autoscaling", "horizontalpodautoscalers")
            | ("policy", "poddisruptionbudgets")
    )
}

pub(crate) async fn prune_applied(
    client: &KubeClient,
    opts: &GlobalOpts,
    manifests: &[Value],
) -> Result<()> {
    // Delete objects matching the selector whose kind/name/namespace
    // is not in the applied set, per resource type present.
    // Prune scope is each applied object's own namespace, never
    // the -n/context namespace alone: manifests pinned to prod
    // must not prune selector matches in default. Distinct
    // group/version/resource triples are distinct kinds even when
    // the plural collides.
    let mut kinds: Vec<(ResourceDef, Option<String>)> = Vec::new();
    let mut keep: std::collections::HashSet<String> = std::collections::HashSet::new();
    for manifest in manifests {
        if let Ok(def) = def_for_object(client, manifest).await {
            let ns = object_ns(opts, client, &def, manifest);
            keep.insert(format!(
                "{}/{}/{}/{}/{}",
                def.gvr.group,
                def.gvr.version,
                def.gvr.resource,
                ns.clone().unwrap_or_default(),
                obj_name(manifest)
            ));
            if !kinds.iter().any(|(k, kns)| k.gvr == def.gvr && *kns == ns) {
                kinds.push((def, ns));
            }
        }
    }
    for (def, ns) in kinds {
        if !prune_allowlisted(&def.gvr) {
            eprintln!(
                "warning: skipping prune for {} (not in allowlist)",
                def.gvr.resource
            );
            continue;
        }
        let objects = filter_objects(opts, client.list(&def.gvr, ns.as_deref()).await?);
        for obj in objects {
            let key = format!(
                "{}/{}/{}/{}/{}",
                def.gvr.group,
                def.gvr.version,
                def.gvr.resource,
                obj_namespace(&obj),
                obj_name(&obj)
            );
            if !keep.contains(&key) {
                let delete_ns = if def.namespaced {
                    Some(obj_namespace(&obj))
                } else {
                    None
                };
                if is_client_dry(opts) {
                    println!(
                        "{}/{} pruned (dry run)",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(obj_name(&obj))
                    );
                } else if is_server_dry(opts) {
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
                    println!(
                        "{}/{} pruned (dry run)",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(obj_name(&obj))
                    );
                } else {
                    client.delete(&def.gvr, delete_ns, obj_name(&obj)).await?;
                    println!(
                        "{}/{} pruned",
                        crate::ui::clean_text(&def.kind.to_lowercase()),
                        crate::ui::clean_text(obj_name(&obj))
                    );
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
            // them as AlreadyExists on the create (#121).
            match client.delete(&def.gvr, ns.as_deref(), &name).await {
                Ok(()) => {}
                Err(e) if e.to_string().contains("NotFound") || e.to_string().contains("404") => {}
                Err(e) => return Err(e),
            }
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
            Err(e) if e.to_string().contains("NotFound") || e.to_string().contains("404") => {}
            Err(e) => return Err(e),
        }
        let replaced = replace_maybe_dry(opts, client, &def, ns.as_deref(), &name, obj).await?;
        result_line(&def, &replaced, &dry_verb(opts, "replaced"), opts);
    }
    Ok(())
}
