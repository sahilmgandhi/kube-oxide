// SPDX-License-Identifier: Apache-2.0
//! `conform` manifest validation (offline by default; `--live`
//! checks the cluster OpenAPI schema) and `kubecm merge`.

use super::*;

pub(crate) fn validate_schema(
    value: &Value,
    schema: &Value,
    definitions: &serde_json::Map<String, Value>,
    path: &str,
) -> Vec<String> {
    validate_schema_depth(value, schema, definitions, path, 0)
}

/// Validation state: a node budget (a self-branching `$ref`/
/// `allOf` schema from a cluster must terminate) and a capped
/// error list (a huge invalid manifest must not produce an
/// unbounded report).
struct ValidateState {
    budget: usize,
    errors: Vec<String>,
    truncated: bool,
}

impl ValidateState {
    fn push(&mut self, error: String) {
        if self.errors.len() < 100 {
            self.errors.push(error);
        } else {
            self.truncated = true;
        }
    }
}

pub(crate) fn validate_schema_depth(
    value: &Value,
    schema: &Value,
    definitions: &serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
) -> Vec<String> {
    let mut state = ValidateState {
        budget: 100_000,
        errors: Vec::new(),
        truncated: false,
    };
    validate_inner(value, schema, definitions, path, depth, &mut state);
    if state.truncated {
        state.errors.push("... further errors truncated".into());
    }
    state.errors
}

fn validate_inner(
    value: &Value,
    schema: &Value,
    definitions: &serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
    state: &mut ValidateState,
) {
    if state.budget == 0 {
        state.push(format!("{path}: validation budget exceeded"));
        return;
    }
    state.budget -= 1;
    if depth > 100 {
        state.push(format!("{path}: schema nesting too deep"));
        return;
    }
    if let Some(allowed) = schema.get("enum").and_then(|v| v.as_array())
        && !allowed.contains(value)
    {
        state.push(format!("{path}: value not in enum"));
    }
    if let Some(reference) = schema.get("$ref").and_then(|v| v.as_str()) {
        let key = reference.trim_start_matches("#/definitions/");
        if let Some(def) = definitions.get(key) {
            validate_inner(value, def, definitions, path, depth + 1, state);
        }
        return;
    }
    // Combinators actually validate (they used to pass anything):
    // allOf = every branch, anyOf = at least one, oneOf = exactly
    // one. Branch errors only surface via the summary line.
    for (key, want) in [("allOf", None), ("anyOf", Some(1usize)), ("oneOf", Some(1))] {
        if let Some(branches) = schema.get(key).and_then(|v| v.as_array()) {
            let mut passed = 0usize;
            for branch in branches {
                let saved = std::mem::take(&mut state.errors);
                let saved_truncated = state.truncated;
                validate_inner(value, branch, definitions, path, depth + 1, state);
                let branch_errors = std::mem::replace(&mut state.errors, saved);
                state.truncated = saved_truncated;
                if branch_errors.is_empty() {
                    passed += 1;
                } else if key == "allOf" {
                    for error in branch_errors {
                        state.push(error);
                    }
                }
            }
            match (key, want) {
                ("anyOf", _) if passed == 0 => {
                    state.push(format!("{path}: value matches no anyOf branch"));
                }
                ("oneOf", _) if passed != 1 => {
                    state.push(format!(
                        "{path}: value matches {passed} oneOf branches, expected 1"
                    ));
                }
                _ => {}
            }
        }
    }
    if value.is_null() {
        return;
    }
    if schema.get("x-kubernetes-int-or-string").is_some()
        || schema.get("format").and_then(|v| v.as_str()) == Some("int-or-string")
    {
        return;
    }
    let shown_path = if path.is_empty() { "/" } else { path };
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
            state.push(format!("{shown_path}: expected one of {types:?}"));
            return;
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
            state.push(format!("{shown_path}: expected {expected}"));
            return;
        }
    }
    // Scalar constraints k8s schemas actually carry.
    if let Some(text) = value.as_str() {
        if let Some(pattern) = schema.get("pattern").and_then(|v| v.as_str())
            && let Ok(re) = crate::util::cached_regex(pattern)
            && !re.is_match(text)
        {
            state.push(format!("{path}: value does not match pattern {pattern}"));
        }
        for (key, is_min) in [("minLength", true), ("maxLength", false)] {
            if let Some(limit) = schema.get(key).and_then(|v| v.as_u64()) {
                let len = text.chars().count() as u64;
                if (is_min && len < limit) || (!is_min && len > limit) {
                    state.push(format!("{path}: length {len} violates {key} {limit}"));
                }
            }
        }
    }
    if let Some(number) = value.as_f64() {
        for (key, is_min) in [("minimum", true), ("maximum", false)] {
            if let Some(limit) = schema.get(key).and_then(|v| v.as_f64())
                && ((is_min && number < limit) || (!is_min && number > limit))
            {
                state.push(format!("{path}: value {number} violates {key} {limit}"));
            }
        }
    }
    if let Some(array) = value.as_array() {
        for (key, is_min) in [("minItems", true), ("maxItems", false)] {
            if let Some(limit) = schema.get(key).and_then(|v| v.as_u64()) {
                let len = array.len() as u64;
                if (is_min && len < limit) || (!is_min && len > limit) {
                    state.push(format!("{path}: {len} items violates {key} {limit}"));
                }
            }
        }
    }
    if let Some(required) = schema.get("required").and_then(|v| v.as_array()) {
        for field in required.iter().filter_map(|v| v.as_str()) {
            if value.get(field).is_none() {
                state.push(format!("{path}/{field}: required field missing"));
            }
        }
    }
    if let Some(object) = value.as_object() {
        let properties = schema.get("properties").and_then(|v| v.as_object());
        let additional = schema.get("additionalProperties");
        for (key, child) in object {
            let child_path = format!("{path}/{key}");
            match properties.and_then(|props| props.get(key)) {
                Some(child_schema) => validate_inner(
                    child,
                    child_schema,
                    definitions,
                    &child_path,
                    depth + 1,
                    state,
                ),
                None => match additional {
                    // additionalProperties as a schema validates
                    // every extra field against it.
                    Some(schema @ Value::Object(_)) => {
                        validate_inner(child, schema, definitions, &child_path, depth + 1, state)
                    }
                    Some(Value::Bool(true)) => {}
                    _ if properties.is_some()
                        && (additional == Some(&Value::Bool(false))
                            || !path.starts_with("values")) =>
                    {
                        state.push(format!("{child_path}: unknown field"));
                    }
                    _ => {}
                },
            }
        }
    }
    if let (Some(items), Some(array)) = (schema.get("items"), value.as_array()) {
        for (i, item) in array.iter().enumerate() {
            validate_inner(
                item,
                items,
                definitions,
                &format!("{path}[{i}]"),
                depth + 1,
                state,
            );
        }
    }
}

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

/// One kubecm input, size-capped: a kubeconfig is credential
/// material a user may be handed, and an unbounded stdin/file
/// read (or a FIFO) must not OOM or hang the merge.
fn read_kubecm_input(file: &str) -> Result<String> {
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
    for file in &files {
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
        // Credentials: 0600 atomic write, temp cleaned on failure.
        crate::fsutil::atomic_write_private(std::path::Path::new(&path), yaml.as_bytes())?;
        eprintln!("merged kubeconfig written to {path}");
    } else {
        eprintln!("warning: merged kubeconfig below includes credentials; treat stdout as secret");
        print!("{yaml}");
    }
    Ok(())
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

    #[test]
    fn schema_combinators_depth_and_error_cap() {
        let defs = serde_json::Map::new();
        // anyOf/oneOf/allOf must actually validate, not pass.
        let any = serde_json::json!({"anyOf":[{"type":"string"},{"type":"integer"}]});
        assert!(validate_schema(&serde_json::json!(3), &any, &defs, "").is_empty());
        assert!(!validate_schema(&serde_json::json!(true), &any, &defs, "").is_empty());
        let one = serde_json::json!({"oneOf":[{"type":"number"},{"type":"integer"}]});
        assert!(!validate_schema(&serde_json::json!(3), &one, &defs, "").is_empty());
        let all = serde_json::json!({"allOf":[{"type":"object","required":["a"]},
            {"type":"object","required":["b"]}]});
        assert!(!validate_schema(&serde_json::json!({"a":1}), &all, &defs, "").is_empty());
        // additionalProperties as a schema validates extra fields.
        let addl = serde_json::json!({"type":"object","properties":{},
            "additionalProperties":{"type":"string"}});
        assert!(!validate_schema(&serde_json::json!({"x":1}), &addl, &defs, "").is_empty());
        assert!(validate_schema(&serde_json::json!({"x":"y"}), &addl, &defs, "").is_empty());
        // Self-branching $ref schema must terminate via budget,
        // not hang or pass.
        let mut defs2 = serde_json::Map::new();
        defs2.insert(
            "Node".into(),
            serde_json::json!({"allOf":[
            {"$ref":"#/definitions/Node"},{"$ref":"#/definitions/Node"}]}),
        );
        let errs = validate_schema(
            &serde_json::json!(1),
            &serde_json::json!({"$ref":"#/definitions/Node"}),
            &defs2,
            "",
        );
        assert!(!errs.is_empty());
        // Error list is capped on a huge invalid object.
        let big: serde_json::Map<String, Value> = (0..5000)
            .map(|i| (format!("k{i}"), serde_json::json!(1)))
            .collect();
        let errs = validate_schema(&Value::Object(big), &addl, &defs, "");
        assert!(errs.len() <= 101, "{}", errs.len());
        // Scalar constraints: pattern/length/bounds/items.
        let pat = serde_json::json!({"type":"string","pattern":"^[a-z]+$","maxLength":3});
        assert!(!validate_schema(&serde_json::json!("ABC"), &pat, &defs, "").is_empty());
        assert!(!validate_schema(&serde_json::json!("abcd"), &pat, &defs, "").is_empty());
        assert!(validate_schema(&serde_json::json!("abc"), &pat, &defs, "").is_empty());
        let num = serde_json::json!({"type":"integer","minimum":1,"maximum":5});
        assert!(!validate_schema(&serde_json::json!(9), &num, &defs, "").is_empty());
        let arr = serde_json::json!({"type":"array","minItems":1});
        assert!(!validate_schema(&serde_json::json!([]), &arr, &defs, "").is_empty());
    }

    #[test]
    fn kubecm_input_is_capped() {
        let dir = crate::fsutil::private_temp_dir("kube-oxide-kubecm-test").unwrap();
        let path = dir.path().join("big.yaml");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(17 * 1024 * 1024).unwrap();
        drop(file);
        assert!(read_kubecm_input(path.to_str().unwrap()).is_err());
        std::fs::write(&path, "apiVersion: v1\n").unwrap();
        assert!(read_kubecm_input(path.to_str().unwrap()).is_ok());
        assert!(read_kubecm_input("/nonexistent/kubeconfig").is_err());
    }
}
