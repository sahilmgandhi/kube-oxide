use super::*;

pub(crate) async fn cmd_patch(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Patch(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let patch_text = match (&args.patch, &args.patch_file) {
        (Some(p), None) => p.clone(),
        (None, Some(path)) => {
            crate::fsutil::read_text_capped(std::path::Path::new(path), 16 * 1024 * 1024)
                .ok_or_else(|| anyhow::anyhow!("error: cannot read --patch-file {path}"))?
        }
        (Some(_), Some(_)) => {
            bail!("error: --patch and --patch-file cannot be specified together")
        }
        (None, None) => bail!("error: must specify --patch or --patch-file"),
    };
    let patch_type = args
        .patch_type
        .clone()
        .unwrap_or_else(|| "strategic".into());
    // An unknown --type must not silently become strategic-merge.
    let content_type = match patch_type.as_str() {
        "merge" => "application/merge-patch+json",
        "json" => "application/json-patch+json",
        "strategic" => "application/strategic-merge-patch+json",
        other => bail!("error: invalid --type value \"{other}\" (merge|json|strategic)"),
    };
    if names.is_empty() || names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name to patch.");
    }
    // #143: YAML patches convert to JSON before sending (upstream
    // yaml.YAMLToJSON); raw YAML used to 400.
    let patch_value: Value = crate::yaml::from_str(&patch_text)
        .map_err(|e| anyhow::anyhow!("error: invalid patch: {e}"))?;
    if patch_type == "json" && !patch_value.is_array() {
        bail!("error: --type=json patch must be a JSON array of operations");
    }
    let patch_bytes = serde_json::to_vec(&patch_value)?;
    for name in names {
        if is_client_dry(opts) {
            if matches!(opts.output.as_deref(), Some("yaml" | "json")) {
                let mut obj = client.get(&def.gvr, ns.as_deref(), &name).await?;
                // Dispatch by --type (#143), not always strategic.
                match patch_type.as_str() {
                    "json" => crate::kubectl::kustomize::apply_json6902(&mut obj, &patch_value),
                    "merge" => super::super::apply_merge_patch(&mut obj, &patch_value),
                    _ => crate::kubectl::kustomize::strategic_merge(&mut obj, &patch_value),
                }
                print_objects(opts, &def, &[obj], true)?;
            } else {
                println!(
                    "{}/{} patched (dry run)",
                    crate::ui::clean_text(&def.kind.to_lowercase()),
                    crate::ui::clean_text(&name)
                );
            }
            continue;
        }
        // Server dry-run must reach the apiserver so invalid patches
        // (e.g. JSON Patch removing a missing path) fail validation.
        let mut path = def.gvr.object_path(ns.as_deref(), &name);
        if let Some(sub) = &args.subresource {
            if sub.is_empty() || !sub.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                bail!("error: invalid --subresource \"{sub}\"");
            }
            path = format!("{path}/{sub}");
        }
        let path = if is_server_dry(opts) {
            format!("{path}?dryRun=All")
        } else {
            path
        };
        let patched = client
            .patch_typed(&path, content_type, patch_bytes.clone())
            .await?;
        result_line(&def, &patched, &dry_verb(opts, "patched"), opts);
    }
    Ok(())
}

pub(crate) async fn cmd_scale(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Scale(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let (ty, names) = parse_type_names(&args.args);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let replicas: i64 = match &args.replicas {
        Some(v) => {
            let n: i64 = v
                .parse()
                .map_err(|_| anyhow::anyhow!("error: invalid --replicas value \"{v}\""))?;
            if n < 0 {
                bail!("error: --replicas must be >= 0");
            }
            n
        }
        None => bail!("error: --replicas is required"),
    };
    let mut names: Vec<(String, Option<String>)> = names.into_iter().map(|n| (n, None)).collect();
    if names.is_empty() && opts.selector.is_some() {
        let objects = client.list(&def.gvr, ns.as_deref()).await?;
        names = filter_objects(opts, objects)
            .iter()
            .map(|o| {
                (
                    obj_name(o).to_string(),
                    def.namespaced.then(|| obj_namespace(o).to_string()),
                )
            })
            .collect();
    }
    if names.is_empty() || names.iter().any(|(n, _)| n.is_empty()) {
        bail!("error: You must specify a resource name to scale.");
    }
    let current_replicas: Option<i64> = match &args.current_replicas {
        Some(v) => Some(
            v.parse()
                .map_err(|_| anyhow::anyhow!("error: invalid --current-replicas value \"{v}\""))?,
        ),
        None => None,
    };
    for (name, target_ns) in names {
        let ns = target_ns.as_deref().or(ns.as_deref());
        // #143: use the /scale subresource (GET then PUT with the
        // scale object's resourceVersion), not a merge-patch on
        // spec.replicas: /scale-only RBAC and CRDs whose scale
        // field lives elsewhere both need this.
        let scale_path = format!("{}/scale", def.gvr.object_path(ns, &name));
        if super::super::is_client_dry(opts) {
            // Still validate --current-replicas/--resource-version
            // against the live scale object when readable.
            if current_replicas.is_some() || args.resource_version.is_some() {
                let scale = client.raw_request("GET", &scale_path, None).await?;
                check_scale_preconditions(
                    &scale,
                    current_replicas,
                    args.resource_version.as_deref(),
                    &def,
                    &name,
                )?;
            }
            result_line(
                &def,
                &json!({"metadata": {"name": name}, "spec": {"replicas": replicas}}),
                &dry_verb(opts, "scaled"),
                opts,
            );
            continue;
        }
        let mut scale = client.raw_request("GET", &scale_path, None).await?;
        check_scale_preconditions(
            &scale,
            current_replicas,
            args.resource_version.as_deref(),
            &def,
            &name,
        )?;
        if scale.get("apiVersion").is_none() {
            scale["apiVersion"] = json!("autoscaling/v1");
        }
        if scale.get("kind").is_none() {
            scale["kind"] = json!("Scale");
        }
        scale["spec"]["replicas"] = json!(replicas);
        if let Some(rv) = &args.resource_version {
            scale["metadata"]["resourceVersion"] = json!(rv);
        }
        let path = if super::super::is_server_dry(opts) {
            format!("{scale_path}?dryRun=All")
        } else {
            scale_path
        };
        let updated = client.raw_request("PUT", &path, Some(scale)).await?;
        // result_line prints kind/name from def + metadata.name;
        // the Scale object carries the target's name.
        let mut shown = updated;
        if shown.pointer("/metadata/name").is_none() {
            shown["metadata"]["name"] = json!(name);
        }
        result_line(&def, &shown, &dry_verb(opts, "scaled"), opts);
    }
    Ok(())
}

pub(crate) async fn cmd_label_annotate(opts: &GlobalOpts, annotate: bool) -> Result<()> {
    let (positional, overwrite, all) = match &opts.typed {
        super::typed::TypedCommand::Label(a) => (&a.args, a.overwrite, a.all),
        super::typed::TypedCommand::Annotate(a) => (&a.args, a.overwrite, a.all),
        _ => unreachable!("dispatch"),
    };
    let client = connect(opts).await?;
    let (ty, rest) = parse_type_names(positional);
    // rest = names..., then k=v / k- pairs (contain = or end with -)
    let (names, pairs): (Vec<String>, Vec<String>) = rest
        .into_iter()
        .partition(|a| !a.contains('=') && !a.ends_with('-'));
    // -l/--all selects by label instead of naming (#122); the
    // names are resolved after def/ns below.
    let select_by_label = all || opts.selector.is_some();
    if names.is_empty() && !select_by_label {
        bail!("error: You must specify a resource name.");
    }
    if pairs.is_empty() {
        bail!(
            "error: at least one {} update is required",
            if annotate { "annotation" } else { "label" }
        );
    }
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &client, &def).map(|s| s.to_string());
    let mut names: Vec<(String, Option<String>)> = names.into_iter().map(|n| (n, None)).collect();
    if names.is_empty() && select_by_label {
        let objects = client.list(&def.gvr, ns.as_deref()).await?;
        names = filter_objects(opts, objects)
            .iter()
            .map(|o| {
                (
                    obj_name(o).to_string(),
                    def.namespaced.then(|| obj_namespace(o).to_string()),
                )
            })
            .collect();
        if names.is_empty() {
            bail!("error: no resources found");
        }
    }
    if names.iter().any(|(n, _)| n.is_empty()) {
        bail!("error: You must specify a resource name.");
    }
    let field = if annotate { "annotations" } else { "labels" };
    let mut patch_map = serde_json::Map::new();
    for pair in &pairs {
        if let Some((k, v)) = pair.split_once('=') {
            patch_map.insert(k.into(), Value::String(v.into()));
        } else if let Some(k) = pair.strip_suffix('-') {
            patch_map.insert(k.into(), Value::Null);
        }
    }
    for (name, target_ns) in names {
        let ns = target_ns.as_deref().or(ns.as_deref());
        let mut base = None;
        if !overwrite {
            let current = client.get(&def.gvr, ns, &name).await?;
            let existing = current.pointer(&format!("/metadata/{field}"));
            for (k, v) in &patch_map {
                if v.is_null() {
                    continue;
                }
                if let Some(old) = existing.and_then(|m| m.get(k)).and_then(|v| v.as_str())
                    && Some(old) != v.as_str()
                {
                    bail!("error: '{k}' already has a value ({old}), and --overwrite is false");
                }
            }
            base = Some(current);
        }
        let patched = merge_patch_maybe_dry(
            opts,
            &client,
            &def,
            ns,
            &name,
            json!({"metadata": {field: patch_map.clone()}}),
            base,
        )
        .await?;
        result_line(
            &def,
            &patched,
            &dry_verb(opts, if annotate { "annotated" } else { "labeled" }),
            opts,
        );
    }
    Ok(())
}

/// `--current-replicas` / `--resource-version` preconditions
/// against a Scale object (#143). The PUT that follows carries
/// the scale resourceVersion, so a concurrent scale conflicts
/// instead of racing past the check.
pub(crate) fn check_scale_preconditions(
    scale: &Value,
    current_replicas: Option<i64>,
    resource_version: Option<&str>,
    def: &ResourceDef,
    name: &str,
) -> Result<()> {
    if let Some(want) = current_replicas {
        let actual = scale
            .pointer("/status/replicas")
            .and_then(|v| v.as_i64())
            .or_else(|| scale.pointer("/spec/replicas").and_then(|v| v.as_i64()))
            .unwrap_or(0);
        if actual != want {
            bail!(
                "error: {}/{name} current replicas {actual} != --current-replicas {want}",
                def.kind.to_lowercase()
            );
        }
    }
    if let Some(want_rv) = resource_version {
        let actual_rv = scale
            .pointer("/metadata/resourceVersion")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if actual_rv != want_rv {
            bail!(
                "error: {}/{name} resourceVersion {actual_rv} != --resource-version {want_rv}",
                def.kind.to_lowercase()
            );
        }
    }
    Ok(())
}
