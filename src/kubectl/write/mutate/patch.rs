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
    for name in names {
        if is_client_dry(opts) {
            if matches!(opts.output.as_deref(), Some("yaml" | "json")) {
                let mut obj = client.get(&def.gvr, ns.as_deref(), &name).await?;
                if let Ok(patch) = serde_json::from_str::<Value>(&patch_text) {
                    crate::kubectl::kustomize::strategic_merge(&mut obj, &patch);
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
            .patch_typed(&path, content_type, patch_text.clone().into_bytes())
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
    let mut names = names;
    if names.is_empty() && opts.selector.is_some() {
        let objects = client.list(&def.gvr, ns.as_deref()).await?;
        names = filter_objects(opts, objects)
            .iter()
            .map(|o| obj_name(o).to_string())
            .collect();
    }
    if names.is_empty() || names.iter().any(|n| n.is_empty()) {
        bail!("error: You must specify a resource name to scale.");
    }
    let current_replicas: Option<i64> = match &args.current_replicas {
        Some(v) => Some(
            v.parse()
                .map_err(|_| anyhow::anyhow!("error: invalid --current-replicas value \"{v}\""))?,
        ),
        None => None,
    };
    for name in names {
        if let Some(want_current) = current_replicas {
            let current = client.get(&def.gvr, ns.as_deref(), &name).await?;
            let actual = current
                .pointer("/spec/replicas")
                .and_then(|v| v.as_i64())
                .unwrap_or(1);
            if actual != want_current {
                bail!(
                    "error: {}/{name} current replicas {actual} != --current-replicas {want_current}",
                    def.kind.to_lowercase()
                );
            }
        }
        let patched = merge_patch_maybe_dry(
            opts,
            &client,
            &def,
            ns.as_deref(),
            &name,
            json!({"spec": {"replicas": replicas}}),
            None,
        )
        .await?;
        result_line(&def, &patched, &dry_verb(opts, "scaled"), opts);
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
    let (mut names, pairs): (Vec<String>, Vec<String>) = rest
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
    if names.is_empty() && select_by_label {
        let objects = client.list(&def.gvr, ns.as_deref()).await?;
        names = filter_objects(opts, objects)
            .iter()
            .map(|o| obj_name(o).to_string())
            .collect();
        if names.is_empty() {
            bail!("error: no resources found");
        }
    }
    if names.iter().any(|n| n.is_empty()) {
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
    for name in names {
        let mut base = None;
        if !overwrite {
            let current = client.get(&def.gvr, ns.as_deref(), &name).await?;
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
            ns.as_deref(),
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
