// SPDX-License-Identifier: Apache-2.0
//! kubectl::write — split from the former monolithic kubectl.rs.

use super::*;

pub(crate) fn load_manifests(opts: &GlobalOpts) -> Result<Vec<Value>> {
    let mut docs = Vec::new();
    let mut sources: Vec<String> = Vec::new();
    for file in &opts.filename {
        if file == "-" {
            use std::io::Read;
            let mut buf = String::new();
            std::io::stdin().read_to_string(&mut buf)?;
            sources.push(buf);
        } else {
            let path = std::path::Path::new(file);
            if path.is_dir() {
                let recursive = opts.has("--recursive") || opts.has("-R");
                fn collect(
                    dir: &std::path::Path,
                    recursive: bool,
                    out: &mut Vec<std::path::PathBuf>,
                ) -> Result<()> {
                    for entry in std::fs::read_dir(dir)?.filter_map(|e| e.ok()) {
                        let entry_path = entry.path();
                        if entry_path.is_dir() {
                            if recursive {
                                collect(&entry_path, recursive, out)?;
                            }
                        } else if entry_path
                            .extension()
                            .map(|e| e == "yaml" || e == "yml" || e == "json")
                            .unwrap_or(false)
                        {
                            out.push(entry_path);
                        }
                    }
                    Ok(())
                }
                let mut entries = Vec::new();
                collect(path, recursive, &mut entries)?;
                entries.sort();
                for entry in entries {
                    sources.push(std::fs::read_to_string(entry)?);
                }
            } else {
                sources.push(std::fs::read_to_string(path)?);
            }
        }
    }
    for source in sources {
        for doc in serde_yaml_ng::Deserializer::from_str(&source) {
            let value = Value::deserialize(doc)?;
            if value.is_null() {
                continue;
            }
            if !value.is_object() {
                bail!("error: manifest document is not an object");
            }
            if let Some(metadata) = value.get("metadata")
                && !metadata.is_object()
            {
                bail!("error: manifest metadata is not an object");
            }
            if value.get("kind").and_then(|v| v.as_str()) == Some("List") {
                if let Some(items) = value.get("items").and_then(|v| v.as_array()) {
                    docs.extend(items.iter().cloned());
                }
            } else {
                docs.push(value);
            }
        }
    }
    Ok(docs)
}

use serde::Deserialize;

pub(crate) async fn def_for_object(client: &KubeClient, obj: &Value) -> Result<ResourceDef> {
    let kind = obj
        .get("kind")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("error: object has no kind"))?;
    let api_version = obj
        .get("apiVersion")
        .and_then(|v| v.as_str())
        .unwrap_or("v1");
    let (group, version) = match api_version.split_once('/') {
        Some((g, v)) => (g.to_string(), v.to_string()),
        None => (String::new(), api_version.to_string()),
    };
    for def in registry() {
        if def.kind == kind && def.gvr.group == group && def.gvr.version == version {
            return Ok(def);
        }
    }
    let discovered = client.discover().await.unwrap_or_default();
    for (gvr, namespaced, k) in discovered {
        if k == kind && gvr.group == group && gvr.version == version {
            return Ok(ResourceDef {
                kind: k,
                namespaced,
                aliases: &[],
                gvr,
            });
        }
    }
    bail!("error: no matches for kind \"{kind}\" in version \"{api_version}\"")
}

pub(crate) fn object_ns(opts: &GlobalOpts, def: &ResourceDef, obj: &Value) -> Option<String> {
    if !def.namespaced {
        return None;
    }
    obj.pointer("/metadata/namespace")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| opts.namespace.clone())
        .or_else(|| Some("default".into()))
}

pub(crate) fn result_line(def: &ResourceDef, obj: &Value, verb: &str, opts: &GlobalOpts) {
    match opts.output.as_deref() {
        Some("name") => println!("{}/{}", def.kind.to_lowercase(), obj_name(obj)),
        Some("json") => println!("{}", serde_json::to_string_pretty(obj).unwrap_or_default()),
        Some("yaml") => print!("{}", serde_yaml_ng::to_string(obj).unwrap_or_default()),
        _ => println!("{}/{} {verb}", def.kind.to_lowercase(), obj_name(obj)),
    }
}

pub(crate) async fn create_maybe_dry(
    opts: &GlobalOpts,
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    mut obj: Value,
) -> Result<Value> {
    if let Some(ns) = ns {
        obj["metadata"]["namespace"] = Value::String(ns.to_string());
    }
    match opts.dry_run.as_deref() {
        Some("server") => {
            client
                .raw_request(
                    "POST",
                    &format!("{}?dryRun=All", def.gvr.collection_path(ns)),
                    Some(obj),
                )
                .await
        }
        Some(_) => Ok(obj),
        None => client.create(&def.gvr, ns, obj).await,
    }
}

pub(crate) async fn cmd_create(opts: &GlobalOpts) -> Result<()> {
    // create -f, plus generators: namespace/configmap/secret/serviceaccount
    if let Some(kind) = opts.rest.first() {
        match kind.as_str() {
            "namespace" | "ns" => {
                let client = connect(opts).await?;
                let name = opts.rest.get(1).cloned().unwrap_or_default();
                let obj = json!({"apiVersion":"v1","kind":"Namespace","metadata":{"name":name}});
                let def = resolve_def(&client, "namespaces").await?;
                let created = create_maybe_dry(opts, &client, &def, None, obj).await?;
                result_line(
                    &def,
                    &created,
                    if opts.dry_run.is_some() {
                        "created (dry run)"
                    } else {
                        "created"
                    },
                    opts,
                );
                return Ok(());
            }
            "configmap" | "cm" | "secret" | "serviceaccount" | "sa" => {
                return cmd_create_generator(opts, kind).await;
            }
            "deployment" | "deploy" | "job" | "cronjob" | "cj" | "service" | "svc" => {
                return cmd_create_workload(opts, kind).await;
            }
            "token" => {
                let client = connect(opts).await?;
                let sa = opts
                    .rest
                    .get(1)
                    .cloned()
                    .unwrap_or_else(|| "default".into());
                let ns = opts.namespace.as_deref().unwrap_or("default");
                let duration = opts
                    .flag("--duration")
                    .and_then(|v| crate::client::parse_duration_secs(&v))
                    .unwrap_or(3600.0) as i64;
                let body = json!({
                    "apiVersion": "authentication.k8s.io/v1", "kind": "TokenRequest",
                    "spec": {"expirationSeconds": duration}
                });
                let resp = client
                    .raw_request(
                        "POST",
                        &format!("/api/v1/namespaces/{ns}/serviceaccounts/{sa}/token"),
                        Some(body),
                    )
                    .await?;
                println!(
                    "{}",
                    resp.pointer("/status/token")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                );
                return Ok(());
            }
            _ => {}
        }
    }
    let client = connect(opts).await?;
    for mut obj in load_manifests(opts)? {
        let def = def_for_object(&client, &obj).await?;
        let ns = object_ns(opts, &def, &obj);
        if let Some(ns) = &ns {
            obj["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let created = create_maybe_dry(opts, &client, &def, ns.as_deref(), obj).await?;
        result_line(
            &def,
            &created,
            if opts.dry_run.is_some() {
                "created (dry run)"
            } else {
                "created"
            },
            opts,
        );
    }
    Ok(())
}

pub(crate) async fn cmd_create_generator(opts: &GlobalOpts, kind: &str) -> Result<()> {
    let client = connect(opts).await?;
    // create secret generic|tls|docker-registry NAME ...
    let (subtype, name_idx) = if kind == "secret"
        && matches!(
            opts.rest.get(1).map(|s| s.as_str()),
            Some("generic" | "tls" | "docker-registry")
        ) {
        (opts.rest[1].clone(), 2)
    } else {
        (String::new(), 1)
    };
    let name = opts.rest.get(name_idx).cloned().unwrap_or_default();
    let mut data = serde_json::Map::new();
    let mut i = name_idx + 1;
    while i < opts.rest.len() {
        let arg = opts.rest[i].clone();
        let value_of = |arg: &str, flag: &str, i: &mut usize| -> Option<String> {
            if let Some(v) = arg.strip_prefix(&format!("{flag}=")) {
                Some(v.to_string())
            } else if arg == flag {
                *i += 1;
                opts.rest.get(*i).cloned()
            } else {
                None
            }
        };
        if let Some(lit) = value_of(&arg, "--from-literal", &mut i) {
            if let Some((k, v)) = lit.split_once('=') {
                data.insert(k.into(), Value::String(v.into()));
            }
        } else if let Some(file) = value_of(&arg, "--from-file", &mut i) {
            let (key, path) = match file.split_once('=') {
                Some((k, p)) => (k.to_string(), p.to_string()),
                None => (
                    std::path::Path::new(&file)
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    file.clone(),
                ),
            };
            data.insert(key, Value::String(std::fs::read_to_string(path)?));
        } else if let Some(file) = value_of(&arg, "--from-env-file", &mut i) {
            for line in std::fs::read_to_string(&file)?.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    let v = v.trim().trim_matches(|c| c == '"' || c == '\'');
                    data.insert(k.trim().into(), Value::String(v.into()));
                }
            }
        }
        i += 1;
    }
    let (resource, obj) = match kind {
        "configmap" | "cm" => (
            "configmaps",
            json!({"apiVersion":"v1","kind":"ConfigMap","metadata":{"name":name},"data":data}),
        ),
        "secret" => {
            let (secret_type, raw): (&str, serde_json::Map<String, Value>) = match subtype.as_str()
            {
                "tls" => {
                    let cert = opts
                        .flag("--cert")
                        .ok_or_else(|| anyhow::anyhow!("error: --cert is required"))?;
                    let key = opts
                        .flag("--key")
                        .ok_or_else(|| anyhow::anyhow!("error: --key is required"))?;
                    let mut raw = serde_json::Map::new();
                    raw.insert(
                        "tls.crt".into(),
                        Value::String(std::fs::read_to_string(cert)?),
                    );
                    raw.insert(
                        "tls.key".into(),
                        Value::String(std::fs::read_to_string(key)?),
                    );
                    ("kubernetes.io/tls", raw)
                }
                "docker-registry" => {
                    let server = opts.flag("--docker-server").unwrap_or_default();
                    let username = opts.flag("--docker-username").unwrap_or_default();
                    let password = opts.flag("--docker-password").unwrap_or_default();
                    let email = opts.flag("--docker-email").unwrap_or_default();
                    let auth = base64_encode(format!("{username}:{password}").as_bytes());
                    let config = json!({"auths": {server: {
                            "username": username, "password": password,
                            "email": email, "auth": auth}}});
                    let mut raw = serde_json::Map::new();
                    raw.insert(
                        ".dockerconfigjson".into(),
                        Value::String(config.to_string()),
                    );
                    ("kubernetes.io/dockerconfigjson", raw)
                }
                _ => ("Opaque", data),
            };
            let encoded: serde_json::Map<String, Value> = raw
                .into_iter()
                .map(|(k, v)| {
                    (
                        k,
                        Value::String(base64_encode(v.as_str().unwrap_or("").as_bytes())),
                    )
                })
                .collect();
            (
                "secrets",
                json!({"apiVersion":"v1","kind":"Secret","metadata":{"name":name},"type":secret_type,"data":encoded}),
            )
        }
        _ => (
            "serviceaccounts",
            json!({"apiVersion":"v1","kind":"ServiceAccount","metadata":{"name":name}}),
        ),
    };
    let def = resolve_def(&client, resource).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let created = create_maybe_dry(opts, &client, &def, ns.as_deref(), obj).await?;
    result_line(
        &def,
        &created,
        if opts.dry_run.is_some() {
            "created (dry run)"
        } else {
            "created"
        },
        opts,
    );
    Ok(())
}

pub fn base64_encode(bytes: &[u8]) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(CHARS[(b[0] >> 2) as usize] as char);
        out.push(CHARS[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            CHARS[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            CHARS[(b[2] & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub(crate) async fn cmd_apply(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let server_side = opts.has("--server-side");
    let prune = opts.has("--prune");
    if prune
        && opts
            .selector
            .as_deref()
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
    {
        bail!("error: --prune requires a non-empty -l/--selector");
    }
    let manifests = if let Some(dir) = opts.flag("-k").or_else(|| opts.flag("--kustomize")) {
        kustomize_build(std::path::Path::new(&dir))?
    } else {
        load_manifests(opts)?
    };
    for mut obj in manifests.clone() {
        let def = def_for_object(&client, &obj).await?;
        let ns = object_ns(opts, &def, &obj);
        if let Some(ns) = &ns {
            obj["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let name = obj_name(&obj).to_string();
        if opts.dry_run.as_deref() == Some("server") {
            let fm = opts
                .flag("--field-manager")
                .unwrap_or_else(|| "kubectl-oxide".into());
            let path = format!(
                "{}?fieldManager={fm}&dryRun=All",
                def.gvr.object_path(ns.as_deref(), &name)
            );
            let applied = client
                .patch_typed(
                    &path,
                    "application/apply-patch+yaml",
                    serde_yaml_ng::to_string(&obj)?.into_bytes(),
                )
                .await?;
            result_line(&def, &applied, "configured (dry run)", opts);
            continue;
        }
        if opts.dry_run.is_some() {
            result_line(&def, &obj, "configured (dry run)", opts);
            continue;
        }
        let existing = client.get(&def.gvr, ns.as_deref(), &name).await.ok();
        if server_side {
            let force = if opts.has("--force-conflicts") {
                "&force=true"
            } else {
                ""
            };
            let fm = opts
                .flag("--field-manager")
                .unwrap_or_else(|| "kubectl-oxide".into());
            let path = format!(
                "{}?fieldManager={fm}{force}",
                def.gvr.object_path(ns.as_deref(), &name)
            );
            let applied = client
                .patch_typed(
                    &path,
                    "application/apply-patch+yaml",
                    serde_yaml_ng::to_string(&obj)?.into_bytes(),
                )
                .await?;
            result_line(
                &def,
                &applied,
                if existing.is_some() {
                    "configured"
                } else {
                    "created"
                },
                opts,
            );
            continue;
        }
        // Client-side apply: three-way merge against the
        // last-applied-configuration annotation, like kubectl.
        let manifest_json = serde_json::to_string(&obj)?;
        obj["metadata"]["annotations"]["kubectl.kubernetes.io/last-applied-configuration"] =
            Value::String(manifest_json);
        match existing {
            None => {
                let created = client.create(&def.gvr, ns.as_deref(), obj).await?;
                result_line(&def, &created, "created", opts);
            }
            Some(current) => {
                let original: Value = current
                    .pointer(
                        "/metadata/annotations/kubectl.kubernetes.io~1last-applied-configuration",
                    )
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
                let patched = client
                    .merge_patch(&def.gvr, ns.as_deref(), &name, patch)
                    .await?;
                result_line(&def, &patched, "configured", opts);
            }
        }
    }
    if prune {
        prune_applied(&client, opts, &manifests).await?;
    }
    Ok(())
}

pub(crate) async fn prune_applied(
    client: &KubeClient,
    opts: &GlobalOpts,
    manifests: &[Value],
) -> Result<()> {
    // Delete objects matching the selector whose kind/name/namespace
    // is not in the applied set, per resource type present.
    let mut kinds: Vec<ResourceDef> = Vec::new();
    let mut keep: std::collections::HashSet<String> = std::collections::HashSet::new();
    for manifest in manifests {
        if let Ok(def) = def_for_object(client, manifest).await {
            keep.insert(format!(
                "{}/{}/{}",
                def.gvr.resource,
                object_ns(opts, &def, manifest).unwrap_or_default(),
                obj_name(manifest)
            ));
            if !kinds
                .iter()
                .any(|k: &ResourceDef| k.gvr.resource == def.gvr.resource)
            {
                kinds.push(def);
            }
        }
    }
    const PRUNE_ALLOWLIST: &[&str] = &[
        "configmaps",
        "services",
        "deployments",
        "daemonsets",
        "statefulsets",
        "replicasets",
        "jobs",
        "cronjobs",
        "ingresses",
        "persistentvolumeclaims",
        "serviceaccounts",
        "roles",
        "rolebindings",
        "horizontalpodautoscalers",
        "poddisruptionbudgets",
        "networkpolicies",
    ];
    for def in kinds {
        if !PRUNE_ALLOWLIST.contains(&def.gvr.resource.as_str()) {
            eprintln!(
                "warning: skipping prune for {} (not in allowlist)",
                def.gvr.resource
            );
            continue;
        }
        let ns = scope_ns(opts, &def).map(|s| s.to_string());
        let objects = filter_objects(opts, client.list(&def.gvr, ns.as_deref()).await?);
        for obj in objects {
            let key = format!(
                "{}/{}/{}",
                def.gvr.resource,
                obj_namespace(&obj),
                obj_name(&obj)
            );
            if !keep.contains(&key) {
                if opts.dry_run.is_some() {
                    println!(
                        "{}/{name} pruned (dry run)",
                        def.kind.to_lowercase(),
                        name = obj_name(&obj)
                    );
                } else {
                    let delete_ns = if def.namespaced {
                        Some(obj_namespace(&obj))
                    } else {
                        None
                    };
                    client.delete(&def.gvr, delete_ns, obj_name(&obj)).await?;
                    println!("{}/{} pruned", def.kind.to_lowercase(), obj_name(&obj));
                }
            }
        }
    }
    Ok(())
}

pub(crate) async fn cmd_replace(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let force = opts.has("--force");
    for mut obj in load_manifests(opts)? {
        let def = def_for_object(&client, &obj).await?;
        let ns = object_ns(opts, &def, &obj);
        if let Some(ns) = &ns {
            obj["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let name = obj_name(&obj).to_string();
        if opts.dry_run.is_some() {
            result_line(&def, &obj, "replaced (dry run)", opts);
            continue;
        }
        if force {
            let _ = client.delete(&def.gvr, ns.as_deref(), &name).await;
            let created = client.create(&def.gvr, ns.as_deref(), obj).await?;
            result_line(&def, &created, "replaced", opts);
            continue;
        }
        if let Ok(existing) = client.get(&def.gvr, ns.as_deref(), &name).await
            && let Some(rv) = existing.pointer("/metadata/resourceVersion")
        {
            obj["metadata"]["resourceVersion"] = rv.clone();
        }
        let replaced = client.replace(&def.gvr, ns.as_deref(), &name, obj).await?;
        result_line(&def, &replaced, "replaced", opts);
    }
    Ok(())
}

pub(crate) async fn cmd_delete(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let ignore_not_found = opts.ignore_not_found;
    let grace = opts.flag("--grace-period");
    let force = opts.has("--force");
    let mut targets: Vec<(ResourceDef, Option<String>, String)> = Vec::new();
    if !opts.filename.is_empty() {
        for obj in load_manifests(opts)? {
            let def = def_for_object(&client, &obj).await?;
            let ns = object_ns(opts, &def, &obj);
            targets.push((def, ns, obj_name(&obj).to_string()));
        }
    } else if !opts.rest.is_empty() {
        let positional = positionals(&opts.rest);
        if positional.is_empty() {
            bail!("error: You must specify the type of resource to delete.");
        }
        let (ty, names) = parse_type_names(&positional);
        let def = resolve_def(&client, &ty).await?;
        let ns = scope_ns(opts, &def).map(|s| s.to_string());
        if names.is_empty() {
            // kubectl requires --all or a selector; never delete a
            // whole collection on a bare `delete <type>`.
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
            if !has_selector && !opts.has("--all") {
                bail!(
                    "error: resource(s) were provided, but no name, label selector, or --all flag specified"
                );
            }
            let objects = filter_objects(opts, client.list(&def.gvr, ns.as_deref()).await?);
            for obj in objects {
                targets.push((
                    def.clone(),
                    Some(obj_namespace(&obj).to_string()),
                    obj_name(&obj).to_string(),
                ));
            }
        } else {
            for name in names {
                targets.push((def.clone(), ns.clone(), name));
            }
        }
    }
    if targets.is_empty() {
        bail!("error: You must specify the type of resource to delete.");
    }
    for (def, ns, name) in targets {
        if opts.dry_run.is_some() {
            println!("{}/{name} deleted (dry run)", def.kind.to_lowercase());
            continue;
        }
        let result = if force || grace.as_deref() == Some("0") {
            client.kill(&def.gvr, ns.as_deref(), &name).await
        } else {
            client.delete(&def.gvr, ns.as_deref(), &name).await
        };
        match result {
            Ok(()) => println!("{}/{name} deleted", def.kind.to_lowercase()),
            Err(e) => {
                if ignore_not_found && format!("{e}").contains("not found") {
                    continue;
                }
                return Err(e);
            }
        }
    }
    Ok(())
}

/// Positionals from rest, skipping flags and their values.
pub fn positionals(rest: &[String]) -> Vec<String> {
    const VALUE_FLAGS: &[&str] = &[
        "-p",
        "--patch",
        "--set",
        "--set-string",
        "--set-json",
        "--set-file",
        "--set-literal",
        "--values",
        "--show-only",
        "--output-dir",
        "--kube-version",
        "--api-versions",
        "--destination",
        "-d",
        "--history-max",
        "--keyring",
        "--username",
        "--password",
        "--ca-file",
        "--cert-file",
        "--key-file",
        "--timeout",
        "--version",
        "--repo",
        "--type",
        "--replicas",
        "--port",
        "--target-port",
        "--name",
        "--image",
        "--restart",
        "--min",
        "--max",
        "--cpu-percent",
        "--for",
        "--timeout",
        "--to-revision",
        "--grace-period",
        "--limits",
        "--requests",
        "--from-literal",
        "--from-file",
        "-c",
        "--container",
        "--tail",
        "--since",
        "--selector",
        "-l",
        "--field-selector",
        "--include",
        "--exclude",
        "--output",
        "-output",
        "--kubernetes-version",
        "-kubernetes-version",
        "--schema-location",
        "--api-version",
        "--cert",
        "--key",
        "--docker-server",
        "--docker-username",
        "--docker-password",
        "--docker-email",
        "--duration",
        "--address",
        "--include",
        "--exclude",
        "--from-env-file",
        "--tcp",
        "--external-name",
        "--clusterip",
        "--schedule",
        "--limits",
        "--requests",
        "--certificate-authority",
        "--tls-server-name",
        "--proxy-url",
        "-d",
    ];
    let mut out = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        let arg = &rest[i];
        if arg == "--" {
            out.extend_from_slice(&rest[i + 1..]);
            break;
        }
        if VALUE_FLAGS.contains(&arg.as_str()) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') && arg != "-" {
            i += 1;
            continue;
        }
        out.push(arg.clone());
        i += 1;
    }
    out
}

pub fn flag_value(rest: &[String], flag: &str) -> Option<String> {
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            return iter.next().cloned();
        }
        if let Some(v) = arg.strip_prefix(&format!("{flag}=")) {
            return Some(v.to_string());
        }
    }
    None
}

pub(crate) async fn cmd_patch(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let patch_text = opts
        .flag("-p")
        .or_else(|| opts.flag("--patch"))
        .ok_or_else(|| anyhow::anyhow!("error: must specify --patch"))?;
    let patch_type = opts.flag("--type").unwrap_or_else(|| "strategic".into());
    let content_type = match patch_type.as_str() {
        "merge" => "application/merge-patch+json",
        "json" => "application/json-patch+json",
        _ => "application/strategic-merge-patch+json",
    };
    for name in names {
        if opts.dry_run.is_some() {
            println!("{}/{name} patched (dry run)", def.kind.to_lowercase());
            continue;
        }
        let patched = client
            .patch_typed(
                &def.gvr.object_path(ns.as_deref(), &name),
                content_type,
                patch_text.clone().into_bytes(),
            )
            .await?;
        result_line(&def, &patched, "patched", opts);
    }
    Ok(())
}

pub(crate) async fn cmd_scale(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let replicas: i64 = opts
        .flag("--replicas")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("error: --replicas is required"))?;
    for name in names {
        let patched = client
            .merge_patch(
                &def.gvr,
                ns.as_deref(),
                &name,
                json!({"spec": {"replicas": replicas}}),
            )
            .await?;
        result_line(&def, &patched, "scaled", opts);
    }
    Ok(())
}

pub(crate) async fn cmd_label_annotate(opts: &GlobalOpts, annotate: bool) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, rest) = parse_type_names(&positional);
    // rest = names..., then k=v / k- pairs (contain = or end with -)
    let (names, pairs): (Vec<String>, Vec<String>) = rest
        .into_iter()
        .partition(|a| !a.contains('=') && !a.ends_with('-'));
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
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
        if !opts.has("--overwrite") {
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
        }
        let patched = client
            .merge_patch(
                &def.gvr,
                ns.as_deref(),
                &name,
                json!({"metadata": {field: patch_map}}),
            )
            .await?;
        result_line(
            &def,
            &patched,
            if annotate { "annotated" } else { "labeled" },
            opts,
        );
    }
    Ok(())
}

pub(crate) async fn cmd_rollout(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let sub = opts.rest.first().cloned().unwrap_or_default();
    let positional = positionals(opts.rest.get(1..).unwrap_or(&[]));
    if positional.is_empty() {
        bail!("error: You must specify the type of resource to rollout.");
    }
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    for name in &names {
        match sub.as_str() {
            "status" => {
                let watch = opts.watch;
                let timeout_secs: u64 = opts
                    .flag("--timeout")
                    .and_then(|v| v.trim_end_matches('s').parse().ok())
                    .unwrap_or(0);
                let deadline = if timeout_secs > 0 {
                    Some(std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs))
                } else {
                    None
                };
                loop {
                    let obj = client.get(&def.gvr, ns.as_deref(), name).await?;
                    let desired = obj
                        .pointer("/spec/replicas")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(1);
                    let ready = obj
                        .pointer("/status/readyReplicas")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    let updated = obj
                        .pointer("/status/updatedReplicas")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    if ready == desired && updated == desired {
                        println!("{}/{name} successfully rolled out", def.kind.to_lowercase());
                        break;
                    } else {
                        println!(
                            "Waiting for {}/{name} rollout to finish: {updated} out of {desired} new replicas have been updated...",
                            def.kind.to_lowercase()
                        );
                        if !watch {
                            break;
                        }
                        if let Some(deadline) = deadline
                            && std::time::Instant::now() > deadline
                        {
                            bail!("error: timed out waiting for rollout");
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    }
                }
            }
            "history" => {
                let rs_gvr = Gvr::new("apps", "v1", "replicasets");
                let sets = client
                    .list(&rs_gvr, ns.as_deref())
                    .await
                    .unwrap_or_default();
                println!("REVISION  CHANGE-CAUSE");
                let mut revisions: Vec<(i64, String)> = sets
                    .iter()
                    .filter(|rs| {
                        rs.pointer("/metadata/ownerReferences")
                            .and_then(|v| v.as_array())
                            .map(|owners| {
                                owners.iter().any(|o| {
                                    o.get("name").and_then(|v| v.as_str()) == Some(name.as_str())
                                })
                            })
                            .unwrap_or(false)
                    })
                    .map(|rs| {
                        (
                            rs.pointer("/metadata/annotations/deployment.kubernetes.io~1revision")
                                .and_then(|v| v.as_str())
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0),
                            rs.pointer("/metadata/annotations/kubernetes.io~1change-cause")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                        )
                    })
                    .collect();
                revisions.sort();
                for (rev, cause) in revisions {
                    println!("{rev}         {cause}");
                }
            }
            "restart" => {
                let now = chrono_now();
                let patched = client
                    .merge_patch(
                        &def.gvr,
                        ns.as_deref(),
                        name,
                        json!({"spec": {"template": {"metadata": {"annotations": {
                            "kubectl.kubernetes.io/restartedAt": now
                        }}}}}),
                    )
                    .await?;
                result_line(&def, &patched, "restarted", opts);
            }
            "pause" | "resume" => {
                let patched = client
                    .merge_patch(
                        &def.gvr,
                        ns.as_deref(),
                        name,
                        json!({"spec": {"paused": sub == "pause"}}),
                    )
                    .await?;
                result_line(
                    &def,
                    &patched,
                    if sub == "pause" { "paused" } else { "resumed" },
                    opts,
                );
            }
            "undo" => {
                // Roll back to previous ReplicaSet template.
                let rs_gvr = Gvr::new("apps", "v1", "replicasets");
                let sets = client
                    .list(&rs_gvr, ns.as_deref())
                    .await
                    .unwrap_or_default();
                let mut owned: Vec<&Value> = sets
                    .iter()
                    .filter(|rs| {
                        rs.pointer("/metadata/ownerReferences")
                            .and_then(|v| v.as_array())
                            .map(|owners| {
                                owners.iter().any(|o| {
                                    o.get("name").and_then(|v| v.as_str()) == Some(name.as_str())
                                })
                            })
                            .unwrap_or(false)
                    })
                    .collect();
                owned.sort_by_key(|rs| {
                    rs.pointer("/metadata/annotations/deployment.kubernetes.io~1revision")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<i64>().ok())
                        .unwrap_or(0)
                });
                let target_rev = opts
                    .flag("--to-revision")
                    .and_then(|v| v.parse::<i64>().ok());
                let target = match target_rev {
                    Some(rev) => owned.iter().find(|rs| {
                        rs.pointer("/metadata/annotations/deployment.kubernetes.io~1revision")
                            .and_then(|v| v.as_str())
                            .and_then(|s| s.parse::<i64>().ok())
                            == Some(rev)
                    }),
                    None => owned.iter().rev().nth(1),
                }
                .ok_or_else(|| anyhow::anyhow!("error: no rollout history found"))?;
                let template = target
                    .pointer("/spec/template")
                    .cloned()
                    .unwrap_or(json!({}));
                let patched = client
                    .merge_patch(
                        &def.gvr,
                        ns.as_deref(),
                        name,
                        json!({"spec": {"template": template}}),
                    )
                    .await?;
                result_line(&def, &patched, "rolled back", opts);
            }
            other => bail!("error: unknown rollout subcommand \"{other}\""),
        }
    }
    Ok(())
}

pub fn chrono_now() -> String {
    // RFC3339 UTC from unix time without a chrono dependency.
    let secs = now_unix();
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

pub(crate) async fn cmd_set(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let sub = opts.rest.first().cloned().unwrap_or_default();
    let positional = positionals(opts.rest.get(1..).unwrap_or(&[]));
    if positional.is_empty() {
        bail!("error: You must specify the type of resource to set.");
    }
    let (ty, rest) = parse_type_names(&positional);
    let (names, pairs): (Vec<String>, Vec<String>) =
        rest.into_iter().partition(|a| !a.contains('='));
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    for name in &names {
        let mut obj = client.get(&def.gvr, ns.as_deref(), name).await?;
        // Pod spec location: spec.template.spec for workloads, spec for pods.
        let pod_spec_ptr = if def.gvr.resource == "pods" {
            "/spec"
        } else {
            "/spec/template/spec"
        };
        match sub.as_str() {
            "image" => {
                for pair in &pairs {
                    let (container, image) = pair.split_once('=').unwrap();
                    if let Some(containers) = obj
                        .pointer_mut(&format!("{pod_spec_ptr}/containers"))
                        .and_then(|v| v.as_array_mut())
                    {
                        for c in containers.iter_mut() {
                            if container == "*"
                                || c.get("name").and_then(|v| v.as_str()) == Some(container)
                            {
                                c["image"] = Value::String(image.into());
                            }
                        }
                    }
                }
            }
            "env" => {
                for pair in &pairs {
                    let (key, value) = pair.split_once('=').unwrap();
                    if let Some(containers) = obj
                        .pointer_mut(&format!("{pod_spec_ptr}/containers"))
                        .and_then(|v| v.as_array_mut())
                    {
                        for c in containers.iter_mut() {
                            let env = c
                                .as_object_mut()
                                .unwrap()
                                .entry("env")
                                .or_insert_with(|| json!([]));
                            if let Some(arr) = env.as_array_mut() {
                                arr.retain(|e| e.get("name").and_then(|v| v.as_str()) != Some(key));
                                arr.push(json!({"name": key, "value": value}));
                            }
                        }
                    }
                }
            }
            "resources" => {
                // --limits=cpu=500m,memory=512Mi --requests=...
                for flag in ["--limits", "--requests"] {
                    if let Some(spec) = flag_value(&opts.rest, flag) {
                        let field = flag.trim_start_matches('-');
                        if let Some(containers) = obj
                            .pointer_mut(&format!("{pod_spec_ptr}/containers"))
                            .and_then(|v| v.as_array_mut())
                        {
                            for c in containers.iter_mut() {
                                for pair in spec.split(',') {
                                    if let Some((k, v)) = pair.split_once('=') {
                                        c["resources"][field][k] = Value::String(v.into());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            other => bail!("error: unknown set subcommand \"{other}\" (image|env|resources)"),
        }
        let patch = if def.gvr.resource == "pods" {
            json!({"spec": obj.get("spec").cloned().unwrap_or(json!({}))})
        } else {
            json!({"spec": {"template": {"spec": obj
                .pointer("/spec/template/spec")
                .cloned()
                .unwrap_or(json!({}))}}})
        };
        let replaced = client
            .merge_patch(&def.gvr, ns.as_deref(), name, patch)
            .await?;
        result_line(&def, &replaced, &format!("{sub} updated"), opts);
    }
    Ok(())
}

pub(crate) async fn cmd_expose(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let port: i64 = opts
        .flag("--port")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("error: --port is required"))?;
    let target_port = opts
        .flag("--target-port")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(port);
    let svc_type = opts.flag("--type").unwrap_or_else(|| "ClusterIP".into());
    for name in &names {
        let source = client.get(&def.gvr, ns.as_deref(), name).await?;
        let selector = source
            .pointer("/spec/template/metadata/labels")
            .or_else(|| source.pointer("/metadata/labels"))
            .cloned()
            .unwrap_or(json!({}));
        if selector.as_object().map(|m| m.is_empty()).unwrap_or(true) {
            bail!("error: couldn't find selector for {name}; refusing to expose all pods");
        }
        let svc_name = opts.flag("--name").unwrap_or_else(|| name.clone());
        let svc = json!({
            "apiVersion": "v1", "kind": "Service",
            "metadata": {"name": svc_name, "labels": {"run": name}},
            "spec": {"type": svc_type, "selector": selector,
                     "ports": [{"port": port, "targetPort": target_port}]}
        });
        let svc_def = resolve_def(&client, "services").await?;
        let created = client.create(&svc_def.gvr, ns.as_deref(), svc).await?;
        result_line(&svc_def, &created, "exposed", opts);
    }
    Ok(())
}

pub(crate) async fn cmd_run(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let name = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let image = opts
        .flag("--image")
        .ok_or_else(|| anyhow::anyhow!("error: --image is required"))?;
    let restart = opts.flag("--restart").unwrap_or_else(|| "Always".into());
    let command: Vec<String> = if !opts.after_dashdash.is_empty() {
        opts.after_dashdash.clone()
    } else {
        positional[1..].to_vec()
    };
    let mut container = json!({"name": name, "image": image});
    if !command.is_empty() {
        if opts.has("--command") {
            container["command"] = json!(command);
        } else {
            container["args"] = json!(command);
        }
    }
    if let Some(port) = opts.flag("--port").and_then(|v| v.parse::<i64>().ok()) {
        container["ports"] = json!([{"containerPort": port}]);
    }
    let pod = json!({
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": name, "labels": {"run": name}},
        "spec": {"restartPolicy": restart, "containers": [container]}
    });
    let def = resolve_def(&client, "pods").await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let created = create_maybe_dry(opts, &client, &def, ns.as_deref(), pod).await?;
    result_line(
        &def,
        &created,
        if opts.dry_run.is_some() {
            "created (dry run)"
        } else {
            "created"
        },
        opts,
    );
    Ok(())
}

pub(crate) async fn cmd_autoscale(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let min: i64 = opts.flag("--min").and_then(|v| v.parse().ok()).unwrap_or(1);
    let max: i64 = opts
        .flag("--max")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("error: --max is required"))?;
    let cpu: i64 = opts
        .flag("--cpu-percent")
        .and_then(|v| v.parse().ok())
        .unwrap_or(80);
    for name in &names {
        let hpa = json!({
            "apiVersion": "autoscaling/v2", "kind": "HorizontalPodAutoscaler",
            "metadata": {"name": name},
            "spec": {
                "scaleTargetRef": {"apiVersion": format!("{}/{}", def.gvr.group, def.gvr.version).trim_start_matches('/').to_string(),
                                   "kind": def.kind, "name": name},
                "minReplicas": min, "maxReplicas": max,
                "metrics": [{"type": "Resource", "resource": {"name": "cpu",
                    "target": {"type": "Utilization", "averageUtilization": cpu}}}]
            }
        });
        let hpa_def = resolve_def(&client, "hpa").await?;
        let created = client.create(&hpa_def.gvr, ns.as_deref(), hpa).await?;
        result_line(&hpa_def, &created, "autoscaled", opts);
    }
    Ok(())
}

pub(crate) async fn cmd_wait(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    if names.is_empty() {
        bail!("error: You must specify a resource name to wait on.");
    }
    let condition = opts
        .flag("--for")
        .unwrap_or_else(|| "condition=Ready".into());
    let timeout_secs: u64 = opts
        .flag("--timeout")
        .and_then(|v| crate::client::parse_duration_secs(&v))
        .map(|s| s as u64)
        .unwrap_or(30);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        let mut all_met = true;
        for name in &names {
            let obj = match client.get(&def.gvr, ns.as_deref(), name).await {
                Ok(obj) => obj,
                Err(_) if condition == "delete" => continue,
                Err(e) => return Err(e),
            };
            let met = if let Some(cond) = condition.strip_prefix("condition=") {
                let (cond, want) = match cond.split_once('=') {
                    Some((c, w)) => (c, w),
                    None => (cond, "True"),
                };
                obj.pointer("/status/conditions")
                    .and_then(|v| v.as_array())
                    .map(|conds| {
                        conds.iter().any(|c| {
                            c.get("type").and_then(|v| v.as_str()) == Some(cond)
                                && c.get("status").and_then(|v| v.as_str()) == Some(want)
                        })
                    })
                    .unwrap_or(false)
            } else if let Some(expr) = condition.strip_prefix("jsonpath=") {
                // --for=jsonpath='{.status.phase}'=Running
                match expr.rsplit_once('=') {
                    Some((path, want)) => {
                        jsonpath(path, &obj).first().map(|v| v.as_str()) == Some(want)
                    }
                    None => !jsonpath(expr, &obj).is_empty(),
                }
            } else {
                false // delete: get succeeded, so not deleted yet
            };
            if !met {
                all_met = false;
            }
        }
        if all_met {
            for name in &names {
                println!("{}/{name} condition met", def.kind.to_lowercase());
            }
            return Ok(());
        }
        if std::time::Instant::now() > deadline {
            bail!(
                "error: timed out waiting for the condition on {}/{:?}",
                def.kind.to_lowercase(),
                names
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

pub(crate) async fn cmd_diff(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let mut exit = 0;
    fn normalize(value: &Value) -> Value {
        let mut clean = value.clone();
        if let Some(meta) = clean.get_mut("metadata").and_then(|m| m.as_object_mut()) {
            for key in [
                "managedFields",
                "uid",
                "creationTimestamp",
                "generation",
                "resourceVersion",
                "selfLink",
            ] {
                meta.remove(key);
            }
            if let Some(ann) = meta.get_mut("annotations").and_then(|a| a.as_object_mut()) {
                ann.remove("kubectl.kubernetes.io/last-applied-configuration");
                ann.remove("deployment.kubernetes.io/revision");
            }
            for key in ["annotations", "labels"] {
                if meta
                    .get(key)
                    .and_then(|v| v.as_object())
                    .map(|m| m.is_empty())
                    .unwrap_or(false)
                {
                    meta.remove(key);
                }
            }
        }
        if let Some(map) = clean.as_object_mut() {
            map.remove("status");
        }
        clean
    }
    for obj in load_manifests(opts)? {
        let def = def_for_object(&client, &obj).await?;
        let ns = object_ns(opts, &def, &obj);
        let name = obj_name(&obj).to_string();
        let live = client.get(&def.gvr, ns.as_deref(), &name).await.ok();
        let live_yaml = live
            .as_ref()
            .map(|v| serde_yaml_ng::to_string(&normalize(v)).unwrap_or_default())
            .unwrap_or_default();
        let mut desired = normalize(&obj);
        if let Some(ns) = &ns {
            desired["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let desired_yaml = serde_yaml_ng::to_string(&desired)?;
        if live_yaml == desired_yaml {
            continue;
        }
        exit = 1;
        println!(
            "diff -u -N {}/{name} {}/{name}",
            def.kind.to_lowercase(),
            def.kind.to_lowercase()
        );
        // Simple line diff.
        let live_lines: Vec<&str> = live_yaml.lines().collect();
        let desired_lines: Vec<&str> = desired_yaml.lines().collect();
        for line in &live_lines {
            if !desired_lines.contains(line) {
                if opts.color {
                    println!("\x1b[31m-{line}\x1b[0m");
                } else {
                    println!("-{line}");
                }
            }
        }
        for line in &desired_lines {
            if !live_lines.contains(line) {
                if opts.color {
                    println!("\x1b[32m+{line}\x1b[0m");
                } else {
                    println!("+{line}");
                }
            }
        }
    }
    std::process::exit(exit);
}
pub(crate) async fn cmd_edit(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let editor = std::env::var("KUBE_EDITOR")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    for name in &names {
        let obj = client.get(&def.gvr, ns.as_deref(), name).await?;
        let mut clean = obj.clone();
        if let Some(meta) = clean.get_mut("metadata").and_then(|v| v.as_object_mut()) {
            meta.remove("managedFields");
        }
        let dir = std::env::temp_dir().join(format!(
            "kubectl-oxide-edit-{}-{}",
            std::process::id(),
            now_unix() % 1_000_000
        ));
        std::fs::create_dir(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let file = dir.join("edit.yaml");
        std::fs::write(&file, serde_yaml_ng::to_string(&clean)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
        }
        let mut editor_parts = editor.split_whitespace();
        let editor_bin = editor_parts.next().unwrap_or("vi");
        let editor_args: Vec<&str> = editor_parts.collect();
        let status = std::process::Command::new(editor_bin)
            .args(&editor_args)
            .arg(&file)
            .env_remove("KUBE_OXIDE_TOKEN")
            .status();
        let edited_text = std::fs::read_to_string(&file);
        let _ = std::fs::remove_dir_all(&dir);
        let status = status?;
        if !status.success() {
            bail!("error: editor exited with {status}");
        }
        let edited: Value = serde_yaml_ng::from_str(&edited_text?)?;
        if edited == clean {
            println!("Edit cancelled, no changes made.");
            continue;
        }
        let replaced = client
            .replace(&def.gvr, ns.as_deref(), name, edited)
            .await?;
        result_line(&def, &replaced, "edited", opts);
    }
    Ok(())
}

// ---- debug commands ----
