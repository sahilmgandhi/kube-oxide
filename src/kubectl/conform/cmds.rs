use super::*;

pub(crate) async fn cmd_conform(opts: &GlobalOpts) -> Result<()> {
    // Offline by default (#41): built-in kinds validated against the
    // compiled registry + basic field checks, no kubeconfig/cluster.
    // --live (or -live) fetches cluster OpenAPI for full schema/CRDs.
    let super::typed::TypedCommand::Conform(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let mut conform_opts = opts.clone();
    for positional in &args.args {
        conform_opts.filename.push(positional.clone());
    }
    let manifests = load_manifests(&conform_opts)?;
    if manifests.is_empty() {
        bail!("error: no manifests to validate (use -f or pass files)");
    }
    let live = args.live;
    let definitions = if live {
        let client = connect(opts).await?;
        let openapi = client
            .raw_request("GET", "/openapi/v2", None)
            .await
            .map_err(|e| anyhow::anyhow!("error: fetching cluster OpenAPI for validation: {e}"))?;
        openapi
            .get("definitions")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default()
    } else {
        Default::default()
    };
    let builtin = registry();
    let ignore_missing = args.ignore_missing_schemas;
    let summary = args.summary;
    let json_out = opts.output.as_deref() == Some("json");
    let ctx = ConformCtx {
        definitions: &definitions,
        builtin: &builtin,
        ignore_missing,
        live,
        strict: args.strict,
        json_out,
    };
    let mut tally = ConformTally::default();
    for manifest in &manifests {
        conform_manifest(manifest, &ctx, &mut tally);
    }
    if json_out {
        println!("{}", serde_json::to_string_pretty(&tally.results)?);
    }
    if summary {
        println!(
            "Summary: {} valid, {} invalid, {} skipped",
            tally.valid, tally.invalid, tally.skipped
        );
    }
    if tally.invalid > 0 {
        bail!("error: {} invalid manifest(s)", tally.invalid);
    }
    Ok(())
}

/// Offline conform validation returning JSON results, shared
/// by the CLI and the in-process MCP `conform` tool.
pub(crate) fn conform_validate(manifests: &[Value], ignore_missing: bool) -> (Vec<Value>, usize) {
    let definitions = Default::default();
    let builtin = registry();
    let ctx = ConformCtx {
        definitions: &definitions,
        builtin: &builtin,
        ignore_missing,
        live: false,
        strict: false,
        json_out: true,
    };
    let mut tally = ConformTally::default();
    for manifest in manifests {
        conform_manifest(manifest, &ctx, &mut tally);
    }
    (tally.results, tally.invalid)
}

/// Validation inputs shared across manifests in one run.
struct ConformCtx<'a> {
    definitions: &'a serde_json::Map<String, Value>,
    builtin: &'a [crate::resource::ResourceDef],
    ignore_missing: bool,
    live: bool,
    strict: bool,
    json_out: bool,
}

/// Running conform outcome counts and JSON results.
#[derive(Default)]
struct ConformTally {
    results: Vec<Value>,
    invalid: usize,
    valid: usize,
    skipped: usize,
}

fn conform_manifest(manifest: &Value, ctx: &ConformCtx<'_>, tally: &mut ConformTally) {
    let (definitions, builtin) = (ctx.definitions, ctx.builtin);
    let (ignore_missing, live, strict, json_out) =
        (ctx.ignore_missing, ctx.live, ctx.strict, ctx.json_out);
    let results = &mut tally.results;
    let (invalid, valid, skipped) = (&mut tally.invalid, &mut tally.valid, &mut tally.skipped);
    let kind = manifest.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let api = manifest
        .get("apiVersion")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let name = obj_name(manifest);
    // apiVersion is "v1" (core) or "group/version"; match all three.
    let (group, version) = match api.rsplit_once('/') {
        Some((g, v)) => (g, v),
        None => ("", api),
    };
    let definition = definitions.values().find(|def| {
        def.get("x-kubernetes-group-version-kind")
            .and_then(|v| v.as_array())
            .map(|gvks| {
                gvks.iter().any(|gvk| {
                    gvk.get("kind").and_then(|v| v.as_str()) == Some(kind)
                        && gvk.get("group").and_then(|v| v.as_str()).unwrap_or("") == group
                        && gvk.get("version").and_then(|v| v.as_str()) == Some(version)
                })
            })
            .unwrap_or(false)
    });
    let is_builtin = builtin
        .iter()
        .any(|d| d.kind == kind && d.gvr.group == group && d.gvr.version == version);
    let found = definition.is_some() || (!live && (is_builtin || builtin_schema(kind).is_some()));
    let mut schema_errors = definition
        .map(|def| validate_schema_mode(manifest, def, definitions, "", strict))
        .unwrap_or_default();
    if !live && (is_builtin || builtin_schema(kind).is_some()) {
        // Bundled schema (#26/#51): type/required checks in
        // default mode, plus unknown-field rejection at any
        // described level under -strict. Kinds without a
        // bundled schema keep only the metadata shape check.
        match validate_builtin(manifest, kind, strict) {
            Some(errors) => schema_errors.extend(errors),
            None => {
                if let Some(meta) = manifest.get("metadata")
                    && !meta.is_object()
                {
                    schema_errors.push("metadata must be object".into());
                }
            }
        }
    }
    let (status, detail) = if kind.is_empty() || api.is_empty() {
        *invalid += 1;
        ("INVALID", "missing apiVersion/kind".to_string())
    } else if !schema_errors.is_empty() {
        *invalid += 1;
        ("INVALID", schema_errors.join("; "))
    } else if !found && ignore_missing {
        *skipped += 1;
        ("skipped", format!("unknown kind {api} {kind}"))
    } else if !found {
        *invalid += 1;
        ("INVALID", format!("unknown kind {api} {kind}"))
    } else if manifest.pointer("/metadata/name").is_none()
        && manifest.pointer("/metadata/generateName").is_none()
    {
        *invalid += 1;
        ("INVALID", "metadata.name required".to_string())
    } else {
        *valid += 1;
        ("valid", String::new())
    };
    if json_out {
        results.push(json!({
            "kind": kind, "name": name, "apiVersion": api,
            "status": status, "detail": detail,
        }));
    } else if detail.is_empty() {
        println!(
            "{}/{} - {status}",
            crate::ui::clean_text(kind),
            crate::ui::clean_text(name)
        );
    } else {
        println!(
            "{}/{} - {status}: {}",
            crate::ui::clean_text(kind),
            crate::ui::clean_text(name),
            crate::ui::clean_text(&detail)
        );
    }
}

/// One kubecm input, size-capped: a kubeconfig is credential
/// material a user may be handed, and an unbounded stdin/file
/// read (or a FIFO) must not OOM or hang the merge.
pub(crate) fn read_kubecm_input(file: &str) -> Result<String> {
    const MAX_KUBECONFIG_BYTES: u64 = 16 * 1024 * 1024;
    if file == "-" {
        use std::io::Read;
        let mut buf = String::new();
        std::io::stdin()
            .take(MAX_KUBECONFIG_BYTES + 1)
            .read_to_string(&mut buf)?;
        if buf.len() as u64 > MAX_KUBECONFIG_BYTES {
            bail!("error: stdin kubeconfig exceeds {MAX_KUBECONFIG_BYTES} bytes");
        }
        return Ok(buf);
    }
    crate::fsutil::read_text_capped(std::path::Path::new(file), MAX_KUBECONFIG_BYTES)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "error: cannot read {} (missing, not a regular file, invalid UTF-8, or over {MAX_KUBECONFIG_BYTES} bytes)",
                crate::ui::clean_text(file)
            )
        })
}

fn insert_entry(merged: &mut Value, section: &str, entry: &Value) -> String {
    let name = entry
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let target = merged[section].as_array_mut().unwrap();
    if let Some(existing) = target
        .iter()
        .find(|e| e.get("name").and_then(|v| v.as_str()) == Some(name.as_str()))
    {
        if existing == entry {
            return name;
        }
        let mut n = 1;
        loop {
            let candidate = format!("{name}-{n}");
            if !target
                .iter()
                .any(|e| e.get("name").and_then(|v| v.as_str()) == Some(candidate.as_str()))
            {
                let mut renamed = entry.clone();
                renamed["name"] = Value::String(candidate.clone());
                eprintln!(
                    "warning: duplicate {section} entry \"{}\" renamed to \"{}\"",
                    crate::ui::clean_text(&name),
                    crate::ui::clean_text(&candidate)
                );
                target.push(renamed);
                return candidate;
            }
            n += 1;
        }
    }
    target.push(entry.clone());
    name
}

pub(crate) async fn cmd_kubecm(opts: &GlobalOpts) -> Result<()> {
    // kubecm: merge kubeconfig files.
    let super::typed::TypedCommand::Kubecm(super::typed::KubecmCommand::Merge(args)) = &opts.typed
    else {
        unreachable!("dispatch")
    };
    // Files: positional + -f/--filename (typed, in order).
    // Output: -o/--output (global parser puts it in opts.output).
    let files: Vec<String> = args.files.clone();
    let output: Option<String> = opts.output.clone();
    if files.is_empty() {
        bail!("error: kubecm merge <files...>");
    }
    let mut merged = json!({
        "apiVersion": "v1", "kind": "Config",
        "clusters": [], "contexts": [], "users": []
    });
    // Insert entry, renaming on collision with different content
    // (identical entries dedupe). Returns the final name so
    // context references can be rewired to the right credentials.
    for file in &files {
        kubecm_merge_file(file, &mut merged)?;
    }
    let yaml = crate::yaml::to_string(&merged)?;
    if let Some(path) = output {
        // Credentials: 0600 atomic write, temp cleaned on failure.
        crate::fsutil::atomic_write_private(std::path::Path::new(&path), yaml.as_bytes())?;
        eprintln!("merged kubeconfig written to {path}");
    } else {
        eprintln!("warning: merged kubeconfig below includes credentials; treat stdout as secret");
        print!("{yaml}");
    }
    Ok(())
}

fn kubecm_merge_file(file: &str, merged: &mut Value) -> Result<()> {
    let text = read_kubecm_input(file)?;
    let value: Value = crate::yaml::from_str(&text)?;
    if !value.is_object() {
        bail!("error: {file} is not a kubeconfig mapping");
    }
    for section in ["clusters", "contexts", "users"] {
        if let Some(raw) = value.get(section)
            && !raw.is_array()
        {
            bail!("error: {file}: {section} is not a list");
        }
    }
    // Entry-count cap: insert/rename is linear-scan per entry,
    // so a crafted file with hundreds of thousands of tiny
    // entries is a quadratic hang, not a kubeconfig.
    let entry_count: usize = ["clusters", "contexts", "users"]
        .iter()
        .filter_map(|section| value.get(section).and_then(|v| v.as_array()))
        .map(|entries| entries.len())
        .sum();
    if entry_count > 10_000 {
        bail!(
            "error: {} has {entry_count} entries (max 10000)",
            crate::ui::clean_text(file)
        );
    }
    // Clusters/users first, recording renames for contexts.
    let mut renames: std::collections::HashMap<(&str, String), String> =
        std::collections::HashMap::new();
    for section in ["clusters", "users"] {
        if let Some(entries) = value.get(section).and_then(|v| v.as_array()) {
            for entry in entries {
                let orig = entry
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let final_name = insert_entry(merged, section, entry);
                renames.insert((section, orig), final_name);
            }
        }
    }
    let mut context_renames: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    if let Some(entries) = value.get("contexts").and_then(|v| v.as_array()) {
        for entry in entries {
            let mut entry = entry.clone();
            for (field, section) in [("cluster", "clusters"), ("user", "users")] {
                if let Some(ref_name) = entry
                    .pointer(&format!("/context/{field}"))
                    .and_then(|v| v.as_str())
                    && let Some(final_name) = renames.get(&(section, ref_name.to_string()))
                {
                    entry["context"][field] = Value::String(final_name.clone());
                }
            }
            let orig = entry
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let final_name = insert_entry(merged, "contexts", &entry);
            context_renames.insert(orig, final_name);
        }
    }
    if merged.get("current-context").is_none()
        && let Some(current) = value.get("current-context").and_then(|v| v.as_str())
    {
        let current = context_renames
            .get(current)
            .cloned()
            .unwrap_or_else(|| current.to_string());
        merged["current-context"] = Value::String(current);
    }
    Ok(())
}
