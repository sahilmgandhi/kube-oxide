// SPDX-License-Identifier: Apache-2.0
//! kubectl::conform — split from the former monolithic kubectl.rs.

use super::*;

pub(crate) fn validate_schema(
    value: &Value,
    schema: &Value,
    definitions: &serde_json::Map<String, Value>,
    path: &str,
) -> Vec<String> {
    validate_schema_depth(value, schema, definitions, path, 0)
}

pub(crate) fn validate_schema_depth(
    value: &Value,
    schema: &Value,
    definitions: &serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
) -> Vec<String> {
    let mut errors = Vec::new();
    if depth > 100 {
        return errors;
    }
    if let Some(allowed) = schema.get("enum").and_then(|v| v.as_array())
        && !allowed.contains(value)
    {
        errors.push(format!("{path}: value not in enum"));
    }
    if let Some(reference) = schema.get("$ref").and_then(|v| v.as_str()) {
        let key = reference.trim_start_matches("#/definitions/");
        if let Some(def) = definitions.get(key) {
            return validate_schema_depth(value, def, definitions, path, depth + 1);
        }
        return errors;
    }
    if value.is_null() {
        return errors;
    }
    if schema.get("x-kubernetes-int-or-string").is_some()
        || schema.get("format").and_then(|v| v.as_str()) == Some("int-or-string")
        || schema.get("anyOf").is_some()
        || schema.get("oneOf").is_some()
    {
        return errors;
    }
    if let Some(types) = schema.get("type").and_then(|v| v.as_array()) {
        let ok = types.iter().filter_map(|v| v.as_str()).any(|expected| {
            matches!(
                (expected, value),
                ("object", Value::Object(_))
                    | ("array", Value::Array(_))
                    | ("string", Value::String(_))
                    | ("boolean", Value::Bool(_))
                    | ("null", Value::Null)
            ) || (expected == "integer" && (value.is_i64() || value.is_u64()))
                || (expected == "number" && value.is_number())
        });
        if !ok {
            errors.push(format!(
                "{}: expected one of {types:?}",
                if path.is_empty() { "/" } else { path }
            ));
            return errors;
        }
    }
    if let Some(expected) = schema.get("type").and_then(|v| v.as_str()) {
        let ok = match expected {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            _ => true,
        };
        if !ok {
            errors.push(format!(
                "{}: expected {expected}",
                if path.is_empty() { "/" } else { path }
            ));
            return errors;
        }
    }
    if let Some(required) = schema.get("required").and_then(|v| v.as_array()) {
        for field in required.iter().filter_map(|v| v.as_str()) {
            if value.get(field).is_none() {
                errors.push(format!("{path}/{field}: required field missing"));
            }
        }
    }
    if let (Some(properties), Some(object)) = (
        schema.get("properties").and_then(|v| v.as_object()),
        value.as_object(),
    ) {
        for (key, child) in object {
            if !properties.contains_key(key)
                && (schema.get("additionalProperties") == Some(&Value::Bool(false))
                    || (schema.get("additionalProperties").is_none()
                        && !path.starts_with("values")))
            {
                errors.push(format!("{path}/{key}: unknown field"));
            }
            if let Some(child_schema) = properties.get(key) {
                errors.extend(validate_schema_depth(
                    child,
                    child_schema,
                    definitions,
                    &format!("{path}/{key}"),
                    depth + 1,
                ));
            }
        }
    }
    if let (Some(items), Some(array)) = (schema.get("items"), value.as_array()) {
        for (i, item) in array.iter().enumerate() {
            errors.extend(validate_schema_depth(
                item,
                items,
                definitions,
                &format!("{path}[{i}]"),
                depth + 1,
            ));
        }
    }
    errors
}

pub(crate) async fn cmd_conform(opts: &GlobalOpts) -> Result<()> {
    // Offline by default (#41): built-in kinds validated against the
    // compiled registry + basic field checks, no kubeconfig/cluster.
    // --live (or -live) fetches cluster OpenAPI for full schema/CRDs.
    let mut conform_opts = opts.clone();
    for positional in positionals(&opts.rest) {
        conform_opts.filename.push(positional);
    }
    let manifests = load_manifests(&conform_opts)?;
    if manifests.is_empty() {
        bail!("error: no manifests to validate (use -f or pass files)");
    }
    let live = opts.has("--live") || opts.has("-live");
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
    let ignore_missing =
        opts.has("-ignore-missing-schemas") || opts.has("--ignore-missing-schemas");
    let summary = opts.has("-summary") || opts.has("--summary");
    let json_out = opts.output.as_deref() == Some("json");
    let mut results: Vec<Value> = Vec::new();
    let mut invalid = 0;
    let mut valid = 0;
    let mut skipped = 0;
    for manifest in &manifests {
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
        let found = definition.is_some() || (!live && is_builtin);
        let mut schema_errors = definition
            .map(|def| validate_schema(manifest, def, &definitions, ""))
            .unwrap_or_default();
        if !live && is_builtin {
            // Basic offline field checks.
            const ROOT: &[&str] = &[
                "apiVersion",
                "kind",
                "metadata",
                "spec",
                "data",
                "stringData",
                "type",
                "status",
                "immutable",
                "binaryData",
                "subjects",
                "roleRef",
                "rules",
                "aggregationRule",
                "webhooks",
                "provisioner",
                "parameters",
                "reclaimPolicy",
                "volumeBindingMode",
                "allowVolumeExpansion",
                "mountOptions",
                "secrets",
                "imagePullSecrets",
                "automountServiceAccountToken",
                "labels",
                "annotations",
            ];
            if let Some(obj) = manifest.as_object() {
                for k in obj.keys() {
                    if !ROOT.contains(&k.as_str()) {
                        schema_errors.push(format!("unknown field {k}"));
                    }
                }
            }
            if let Some(meta) = manifest.get("metadata")
                && !meta.is_object()
            {
                schema_errors.push("metadata must be object".into());
            }
            match kind {
                "Deployment" | "StatefulSet" | "DaemonSet" | "ReplicaSet" => {
                    if manifest.pointer("/spec/template").is_none() {
                        schema_errors.push("spec.template required".into());
                    }
                    if let Some(r) = manifest.pointer("/spec/replicas")
                        && !r.is_u64()
                    {
                        schema_errors.push("spec.replicas must be non-negative integer".into());
                    }
                }
                "Pod" => {
                    if manifest
                        .pointer("/spec/containers")
                        .and_then(|v| v.as_array())
                        .map(|a| a.is_empty())
                        .unwrap_or(true)
                    {
                        schema_errors.push("spec.containers required".into());
                    }
                }
                "Service" => {
                    if manifest.pointer("/spec/ports").is_none()
                        && manifest.pointer("/spec/type").and_then(|v| v.as_str())
                            != Some("ExternalName")
                    {
                        schema_errors.push("spec.ports required".into());
                    }
                }
                "ConfigMap" | "Secret" => {
                    for f in ["data", "stringData", "binaryData"] {
                        if let Some(d) = manifest.get(f)
                            && !d.is_object()
                        {
                            schema_errors.push(format!("{f} must be object"));
                        }
                    }
                }
                _ => {}
            }
        }
        let (status, detail) = if kind.is_empty() || api.is_empty() {
            invalid += 1;
            ("INVALID", "missing apiVersion/kind".to_string())
        } else if !schema_errors.is_empty() {
            invalid += 1;
            ("INVALID", schema_errors.join("; "))
        } else if !found && ignore_missing {
            skipped += 1;
            ("skipped", format!("unknown kind {api} {kind}"))
        } else if !found {
            invalid += 1;
            ("INVALID", format!("unknown kind {api} {kind}"))
        } else if manifest.pointer("/metadata/name").is_none()
            && manifest.pointer("/metadata/generateName").is_none()
        {
            invalid += 1;
            ("INVALID", "metadata.name required".to_string())
        } else {
            valid += 1;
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
    if json_out {
        println!("{}", serde_json::to_string_pretty(&results)?);
    }
    if summary {
        println!(
            "Summary: {} valid, {} invalid, {} skipped",
            valid, invalid, skipped
        );
    }
    if invalid > 0 {
        bail!("error: {invalid} invalid manifest(s)");
    }
    Ok(())
}

pub(crate) async fn cmd_kubecm(opts: &GlobalOpts) -> Result<()> {
    // kubecm: merge kubeconfig files.
    let sub = opts.rest.first().cloned().unwrap_or_default();
    match sub.as_str() {
        "merge" => {
            // Files: positional, -f/--filename (global parser), repeatable.
            // Output: -o/--output (global parser puts it in opts.output).
            let mut files: Vec<String> = Vec::new();
            let mut output: Option<String> = opts.output.clone();
            let mut iter = opts.rest[1..].iter();
            while let Some(arg) = iter.next() {
                match arg.as_str() {
                    "-f" | "--filename" => {
                        files.push(
                            iter.next().cloned().ok_or_else(|| {
                                anyhow::anyhow!("error: flag {arg} needs a value")
                            })?,
                        );
                    }
                    "-o" | "--output" => {
                        output =
                            Some(iter.next().cloned().ok_or_else(|| {
                                anyhow::anyhow!("error: flag {arg} needs a value")
                            })?);
                    }
                    _ if arg.starts_with("--output=") => {
                        output = Some(arg["--output=".len()..].to_string());
                    }
                    _ if arg.starts_with("--filename=") => {
                        files.push(arg["--filename=".len()..].to_string());
                    }
                    "-" => files.push("-".into()),
                    _ if arg.starts_with('-') => {
                        bail!("error: unknown flag {arg} for kubecm merge");
                    }
                    _ => files.push(arg.clone()),
                }
            }
            files.extend(opts.filename.iter().cloned());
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
                        if !target.iter().any(|e| {
                            e.get("name").and_then(|v| v.as_str()) == Some(candidate.as_str())
                        }) {
                            let mut renamed = entry.clone();
                            renamed["name"] = Value::String(candidate.clone());
                            eprintln!(
                                "warning: duplicate {section} entry \"{name}\" renamed to \"{candidate}\""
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
            for file in &files {
                let text = if file == "-" {
                    use std::io::Read;
                    let mut buf = String::new();
                    std::io::stdin().read_to_string(&mut buf)?;
                    buf
                } else {
                    std::fs::read_to_string(file)?
                };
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
                            let final_name = insert_entry(&mut merged, section, entry);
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
                                && let Some(final_name) =
                                    renames.get(&(section, ref_name.to_string()))
                            {
                                entry["context"][field] = Value::String(final_name.clone());
                            }
                        }
                        let orig = entry
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let final_name = insert_entry(&mut merged, "contexts", &entry);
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
            }
            let yaml = crate::yaml::to_string(&merged)?;
            if let Some(path) = output {
                // Credentials: write 0600, atomically via temp + rename.
                let tmp = format!("{path}.tmp-{}", std::process::id());
                {
                    use std::io::Write;
                    let mut options = std::fs::OpenOptions::new();
                    options.write(true).create_new(true);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::OpenOptionsExt;
                        options.mode(0o600);
                    }
                    let mut file = options.open(&tmp)?;
                    file.write_all(yaml.as_bytes())?;
                    file.sync_all()?;
                }
                std::fs::rename(&tmp, &path)?;
                eprintln!("merged kubeconfig written to {path}");
            } else {
                eprintln!(
                    "warning: merged kubeconfig below includes credentials; treat stdout as secret"
                );
                print!("{yaml}");
            }
            Ok(())
        }
        _ => bail!("error: kubecm subcommands: merge"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schema_validation() {
        let schema = serde_json::json!({"type":"object","required":["name"],
            "properties":{"name":{"type":"string"}}});
        let defs = serde_json::Map::new();
        assert!(validate_schema(&serde_json::json!({"name":"x"}), &schema, &defs, "").is_empty());
        assert!(!validate_schema(&serde_json::json!({}), &schema, &defs, "").is_empty());
        assert!(!validate_schema(&serde_json::json!({"name":1}), &schema, &defs, "").is_empty());
    }
}
