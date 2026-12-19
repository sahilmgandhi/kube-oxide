// SPDX-License-Identifier: Apache-2.0
//! kubectl::kustomize — split from the former monolithic kubectl.rs.

use super::*;

/// Split a kustomize fieldPath: dots separate segments except inside
/// [key=value] list selectors.
pub(crate) fn parse_field_path(field: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    for c in field.chars() {
        match c {
            '[' => {
                depth += 1;
                cur.push(c);
            }
            ']' => {
                depth = depth.saturating_sub(1);
                cur.push(c);
            }
            '.' if depth == 0 => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn selector_match(segment: &str) -> Option<(&str, &str)> {
    segment
        .strip_prefix('[')?
        .strip_suffix(']')?
        .split_once('=')
}

pub(crate) fn get_field_path<'a>(doc: &'a Value, field: &str) -> Option<&'a Value> {
    let mut current = doc;
    for segment in parse_field_path(field) {
        current = match current {
            Value::Array(arr) => {
                if let Some((k, v)) = selector_match(&segment) {
                    arr.iter().find(|item| {
                        item.get(k).and_then(|x| x.as_str()) == Some(v)
                            || item
                                .pointer(&format!("/{}", k.replace('.', "/")))
                                .and_then(|x| x.as_str())
                                == Some(v)
                    })?
                } else {
                    arr.get(segment.parse::<usize>().ok()?)?
                }
            }
            Value::Object(map) => map.get(&segment)?,
            _ => return None,
        };
    }
    Some(current)
}

pub(crate) fn set_field_path(doc: &mut Value, field: &str, value: Value) {
    let segments = parse_field_path(field);
    if segments.is_empty() {
        return;
    }
    fn descend<'a>(current: &'a mut Value, segment: &str) -> Option<&'a mut Value> {
        match current {
            Value::Array(arr) => {
                if let Some((k, v)) = selector_match(segment) {
                    arr.iter_mut()
                        .find(|item| item.get(k).and_then(|x| x.as_str()) == Some(v))
                } else {
                    segment
                        .parse::<usize>()
                        .ok()
                        .and_then(move |i| arr.get_mut(i))
                }
            }
            Value::Object(map) => Some(map.entry(segment.to_string()).or_insert_with(|| json!({}))),
            _ => None,
        }
    }
    let mut current = doc;
    for segment in &segments[..segments.len() - 1] {
        match descend(current, segment) {
            Some(next) => current = next,
            None => return,
        }
    }
    let last = &segments[segments.len() - 1];
    match current {
        Value::Array(arr) => {
            if let Some((k, v)) = selector_match(last) {
                if let Some(item) = arr
                    .iter_mut()
                    .find(|item| item.get(k).and_then(|x| x.as_str()) == Some(v))
                {
                    *item = value;
                }
            } else if let Ok(i) = last.parse::<usize>()
                && let Some(item) = arr.get_mut(i)
            {
                *item = value;
            }
        }
        Value::Object(map) => {
            map.insert(last.clone(), value);
        }
        _ => {}
    }
}

pub(crate) fn kustomize_build(dir: &std::path::Path) -> Result<Vec<Value>> {
    let root = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut visited = std::collections::HashSet::new();
    kustomize_build_inner(dir, &root, &mut visited, 0)
}

pub(crate) fn kustomize_build_inner(
    dir: &std::path::Path,
    root: &std::path::Path,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
    depth: usize,
) -> Result<Vec<Value>> {
    if depth > 16 {
        bail!("error: kustomization nesting too deep (cycle?)");
    }
    let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    if !visited.insert(canonical.clone()) {
        bail!("error: kustomization cycle at {}", dir.display());
    }
    // Load restrictor: files must stay under the root or under this
    // kustomization's own directory (a ../base's files live outside
    // the overlay root but inside the base). Directory references
    // (../base, ../components) are allowed like kubectl kustomize.
    let own_dir = canonical.clone();
    let check_contained = |path: &std::path::Path| -> Result<()> {
        let canon = path
            .canonicalize()
            .map_err(|e| anyhow::anyhow!("error: {}: {e}", path.display()))?;
        if !canon.starts_with(root) && !canon.starts_with(&own_dir) {
            bail!(
                "error: {} is outside the kustomization root {}",
                path.display(),
                root.display()
            );
        }
        Ok(())
    };
    let kust_path = ["kustomization.yaml", "kustomization.yml", "Kustomization"]
        .iter()
        .map(|n| dir.join(n))
        .find(|p| p.exists())
        .ok_or_else(|| anyhow::anyhow!("error: no kustomization file in {}", dir.display()))?;
    let kust: Value = crate::yaml::from_str(&std::fs::read_to_string(kust_path)?)?;
    let mut docs = Vec::new();
    let mut component_annotations = serde_json::Map::new();
    let mut component_labels: Vec<Value> = Vec::new();
    // components: directories with kind: Component kustomizations;
    // their resources/patches merge into this build.
    if let Some(components) = kust.get("components").and_then(|v| v.as_array()) {
        for component in components {
            if let Some(rel) = component.as_str() {
                let path = dir.join(rel);
                // Component fields (commonAnnotations etc.) apply to
                // the whole build, not just component resources.
                if let Some(comp_kust) =
                    ["kustomization.yaml", "kustomization.yml", "Kustomization"]
                        .iter()
                        .map(|n| path.join(n))
                        .find(|p| p.exists())
                        .and_then(|p| std::fs::read_to_string(p).ok())
                        .and_then(|text| crate::yaml::from_str::<Value>(&text).ok())
                {
                    if let Some(ann) = comp_kust
                        .get("commonAnnotations")
                        .and_then(|v| v.as_object())
                    {
                        for (k, v) in ann {
                            component_annotations.insert(k.clone(), v.clone());
                        }
                    }
                    if let Some(labels) = comp_kust.get("commonLabels").and_then(|v| v.as_object())
                    {
                        component_labels.push(json!({"pairs": labels, "includeSelectors": true, "includeTemplates": true}));
                    }
                    if let Some(labels) = comp_kust.get("labels").and_then(|v| v.as_array()) {
                        component_labels.extend(labels.iter().cloned());
                    }
                }
                docs.extend(kustomize_build_inner(&path, root, visited, depth + 1)?);
            }
        }
    }
    if let Some(resources) = kust.get("resources").and_then(|v| v.as_array()) {
        for resource in resources {
            let Some(rel) = resource.as_str() else {
                continue;
            };
            let path = dir.join(rel);
            if path.is_dir() {
                docs.extend(kustomize_build_inner(&path, root, visited, depth + 1)?);
            } else {
                check_contained(&path)?;
                let text = std::fs::read_to_string(&path)?;
                for value in crate::yaml::from_str_multiple::<Value>(&text)? {
                    if !value.is_null() {
                        docs.push(value);
                    }
                }
            }
        }
    }
    let prefix = kust
        .get("namePrefix")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let suffix = kust
        .get("nameSuffix")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let namespace = kust.get("namespace").and_then(|v| v.as_str());
    let common_labels = kust.get("commonLabels").and_then(|v| v.as_object());
    let images = kust.get("images").and_then(|v| v.as_array());
    // Name mapping for reference rewriting after prefix/suffix.
    let name_mapping: Vec<(String, String)> = if prefix.is_empty() && suffix.is_empty() {
        Vec::new()
    } else {
        docs.iter()
            .filter_map(|doc| {
                doc.pointer("/metadata/name")
                    .and_then(|v| v.as_str())
                    .map(|n| (n.to_string(), format!("{prefix}{n}{suffix}")))
            })
            .collect()
    };
    for doc in &mut docs {
        if let Some(name) = doc
            .pointer("/metadata/name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
        {
            doc["metadata"]["name"] = Value::String(format!("{prefix}{name}{suffix}"));
        }
        if let Some(ns) = namespace {
            doc["metadata"]["namespace"] = Value::String(ns.into());
        }
        if let Some(labels) = common_labels {
            for (k, v) in labels {
                doc["metadata"]["labels"][k] = v.clone();
                if doc.pointer("/spec/template/metadata").is_some() {
                    doc["spec"]["template"]["metadata"]["labels"][k] = v.clone();
                }
                if doc.pointer("/spec/selector/matchLabels").is_some() {
                    doc["spec"]["selector"]["matchLabels"][k] = v.clone();
                }
            }
        }
        // Modern labels: [{pairs, includeSelectors, includeTemplates}]
        let mut label_sets: Vec<Value> = component_labels.clone();
        if let Some(labels) = kust.get("labels").and_then(|v| v.as_array()) {
            label_sets.extend(labels.iter().cloned());
        }
        for label_set in &label_sets {
            let include_selectors = label_set
                .get("includeSelectors")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let include_templates = label_set
                .get("includeTemplates")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if let Some(pairs) = label_set.get("pairs").and_then(|v| v.as_object()) {
                for (k, v) in pairs {
                    doc["metadata"]["labels"][k] = v.clone();
                    if include_templates && doc.pointer("/spec/template/metadata").is_some() {
                        doc["spec"]["template"]["metadata"]["labels"][k] = v.clone();
                    }
                    if include_selectors && doc.pointer("/spec/selector/matchLabels").is_some() {
                        doc["spec"]["selector"]["matchLabels"][k] = v.clone();
                    }
                    if include_selectors
                        && doc.pointer("/spec/selector").is_some()
                        && doc.get("kind").and_then(|v| v.as_str()) == Some("Service")
                    {
                        doc["spec"]["selector"][k] = v.clone();
                    }
                }
            }
        }
        if let Some(images) = images {
            fn rewrite_images(value: &mut Value, images: &[Value]) {
                match value {
                    Value::Object(map) => {
                        if let Some(image) = map
                            .get("image")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                        {
                            for img in images {
                                let name = img.get("name").and_then(|v| v.as_str()).unwrap_or("");
                                // name may itself carry a tag/digest to match.
                                let base = name
                                    .split('@')
                                    .next()
                                    .unwrap_or(name)
                                    .rsplit_once(':')
                                    .filter(|(_, tail)| !tail.contains('/'))
                                    .map(|(head, _)| head)
                                    .unwrap_or(name.split('@').next().unwrap_or(name));
                                if image == name
                                    || image == base
                                    || image.starts_with(&format!("{base}:"))
                                    || image.starts_with(&format!("{base}@"))
                                {
                                    let new_name =
                                        img.get("newName").and_then(|v| v.as_str()).unwrap_or(base);
                                    let new_tag = img.get("newTag").and_then(|v| v.as_str());
                                    let digest = img.get("digest").and_then(|v| v.as_str());
                                    map.insert(
                                        "image".into(),
                                        Value::String(match (digest, new_tag) {
                                            (Some(digest), Some(tag)) => {
                                                format!("{new_name}:{tag}@{digest}")
                                            }
                                            (Some(digest), None) => {
                                                format!("{new_name}@{digest}")
                                            }
                                            (None, Some(tag)) => format!("{new_name}:{tag}"),
                                            (None, None) => new_name.into(),
                                        }),
                                    );
                                }
                            }
                        }
                        for v in map.values_mut() {
                            rewrite_images(v, images);
                        }
                    }
                    Value::Array(arr) => arr.iter_mut().for_each(|v| rewrite_images(v, images)),
                    _ => {}
                }
            }
            rewrite_images(doc, images);
        }
    }
    if !name_mapping.is_empty() {
        fn rewrite_name_refs(value: &mut Value, mapping: &[(String, String)]) {
            match value {
                Value::Object(map) => {
                    for (key, v) in map.iter_mut() {
                        match key.as_str() {
                            "configMap" | "secret" | "configMapRef" | "secretRef"
                            | "configMapKeyRef" | "secretKeyRef" => {
                                if let Some(Value::String(name)) = v.get_mut("name") {
                                    for (old, new) in mapping {
                                        if name == old {
                                            *name = new.clone();
                                        }
                                    }
                                }
                                if let Some(Value::String(name)) = v.get_mut("secretName") {
                                    for (old, new) in mapping {
                                        if name == old {
                                            *name = new.clone();
                                        }
                                    }
                                }
                            }
                            "secretName" | "configMapName" | "serviceAccountName" | "claimName" => {
                                if let Value::String(name) = v {
                                    for (old, new) in mapping {
                                        if name == old {
                                            *name = new.clone();
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                        rewrite_name_refs(v, mapping);
                    }
                }
                Value::Array(arr) => arr.iter_mut().for_each(|v| rewrite_name_refs(v, mapping)),
                _ => {}
            }
        }
        for doc in &mut docs {
            rewrite_name_refs(doc, &name_mapping);
        }
    }
    let mut generated_names: Vec<(String, String)> = Vec::new();
    // configMapGenerator / secretGenerator
    for (field, kind) in [
        ("configMapGenerator", "ConfigMap"),
        ("secretGenerator", "Secret"),
    ] {
        if let Some(generators) = kust.get(field).and_then(|v| v.as_array()) {
            for generator in generators {
                let name = generator.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let mut data = serde_json::Map::new();
                if let Some(literals) = generator.get("literals").and_then(|v| v.as_array()) {
                    for lit in literals {
                        if let Some((k, v)) = lit.as_str().and_then(|s| s.split_once('=')) {
                            data.insert(k.into(), Value::String(v.into()));
                        }
                    }
                }
                if let Some(files) = generator.get("files").and_then(|v| v.as_array()) {
                    for file in files {
                        if let Some(file) = file.as_str() {
                            let (key, path) = match file.split_once('=') {
                                Some((k, p)) => (k.to_string(), p.to_string()),
                                None => (file.to_string(), file.to_string()),
                            };
                            check_contained(&dir.join(&path))?;
                            let content =
                                std::fs::read_to_string(dir.join(&path)).unwrap_or_default();
                            data.insert(key, Value::String(content));
                        }
                    }
                }
                if let Some(envs) = generator.get("envs").and_then(|v| v.as_array()) {
                    for env_file in envs {
                        if let Some(env_file) = env_file.as_str()
                            && check_contained(&dir.join(env_file)).is_ok()
                            && let Ok(content) = std::fs::read_to_string(dir.join(env_file))
                        {
                            for line in content.lines() {
                                if let Some((k, v)) = line.split_once('=') {
                                    data.insert(k.trim().into(), Value::String(v.trim().into()));
                                }
                            }
                        }
                    }
                }
                // Kustomize hash suffix: SHA-256 of the JSON encoding
                // {"data":{...},"kind":K,"name":""[,"type":T]} (secret
                // data base64-encoded), hex transcoded 0->g 1->h 3->k
                // a->m e->t, first 10 chars. Verified against
                // kubectl kustomize output in issue #13.
                let secret_type = generator
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Opaque")
                    .to_string();
                let encoded: serde_json::Map<String, Value> = data
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            Value::String(base64_encode(v.as_str().unwrap_or("").as_bytes())),
                        )
                    })
                    .collect();
                let disable_hash = generator
                    .pointer("/options/disableNameSuffixHash")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    || kust
                        .pointer("/generatorOptions/disableNameSuffixHash")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                let final_name = if disable_hash {
                    format!("{prefix}{name}{suffix}")
                } else {
                    let mut sorted_data = serde_json::Map::new();
                    let source = if kind == "Secret" { &encoded } else { &data };
                    let mut keys: Vec<&String> = source.keys().collect();
                    keys.sort();
                    for key in keys {
                        sorted_data.insert(key.clone(), source[key].clone());
                    }
                    let mut hash_obj = serde_json::Map::new();
                    hash_obj.insert("data".into(), Value::Object(sorted_data));
                    hash_obj.insert("kind".into(), json!(kind));
                    hash_obj.insert("name".into(), json!(""));
                    if kind == "Secret" {
                        hash_obj.insert("type".into(), json!(secret_type));
                    }
                    let hash_input =
                        serde_json::to_string(&Value::Object(hash_obj)).unwrap_or_default();
                    let hex = sha256_hex(hash_input.as_bytes());
                    let suffix_hash: String = hex
                        .chars()
                        .take(10)
                        .map(|c| match c {
                            '0' => 'g',
                            '1' => 'h',
                            '3' => 'k',
                            'a' => 'm',
                            'e' => 't',
                            other => other,
                        })
                        .collect();
                    format!("{prefix}{name}{suffix}-{suffix_hash}")
                };
                let mut obj = json!({
                    "apiVersion": "v1", "kind": kind,
                    "metadata": {"name": final_name},
                });
                if let Some(ns) = namespace {
                    obj["metadata"]["namespace"] = Value::String(ns.into());
                }
                if kind == "Secret" {
                    obj["type"] = json!(secret_type);
                    obj["data"] = Value::Object(encoded);
                } else {
                    obj["data"] = Value::Object(data);
                }
                generated_names.push((name.to_string(), final_name.clone()));
                docs.push(obj);
            }
        }
    }
    // Rewrite references to generated configs (envFrom, volumes).
    if !generated_names.is_empty() {
        fn rewrite_refs(value: &mut Value, mapping: &[(String, String)]) {
            match value {
                Value::Object(map) => {
                    for key in ["name", "configMap", "secretName"] {
                        if let Some(Value::String(current)) = map.get_mut(key) {
                            for (old, new) in mapping {
                                if current == old {
                                    *current = new.clone();
                                }
                            }
                        }
                    }
                    for v in map.values_mut() {
                        rewrite_refs(v, mapping);
                    }
                }
                Value::Array(arr) => arr.iter_mut().for_each(|v| rewrite_refs(v, mapping)),
                _ => {}
            }
        }
        for doc in &mut docs {
            // Don't rewrite the generated objects' own names twice:
            // they already carry the final name.
            let is_generated = generated_names
                .iter()
                .any(|(_, new)| obj_name(doc) == new.as_str());
            if !is_generated {
                rewrite_refs(doc, &generated_names);
            }
        }
    }
    // replacements: source field -> target fields
    if let Some(replacements) = kust.get("replacements").and_then(|v| v.as_array()) {
        for replacement in replacements {
            let source = replacement.get("source");
            let source_value = source.and_then(|src| {
                let kind = src.get("kind").and_then(|v| v.as_str());
                let name = src.get("name").and_then(|v| v.as_str());
                let field = src
                    .get("fieldPath")
                    .and_then(|v| v.as_str())
                    .unwrap_or("metadata.name");
                if let Some(value) = src.get("value") {
                    return Some(value.clone());
                }
                docs.iter()
                    .find(|doc| {
                        kind.map(|k| doc.get("kind").and_then(|v| v.as_str()) == Some(k))
                            .unwrap_or(true)
                            && name.map(|n| obj_name(doc).contains(n)).unwrap_or(true)
                    })
                    .and_then(|doc| get_field_path(doc, field).cloned())
            });
            if let (Some(value), Some(targets)) = (
                source_value,
                replacement.get("targets").and_then(|v| v.as_array()),
            ) {
                for target in targets {
                    let select = target.get("select");
                    let kind = select.and_then(|s| s.get("kind")).and_then(|v| v.as_str());
                    let field_paths: Vec<String> = target
                        .get("fieldPaths")
                        .and_then(|v| v.as_array())
                        .map(|paths| {
                            paths
                                .iter()
                                .filter_map(|p| p.as_str().map(|s| s.to_string()))
                                .collect()
                        })
                        .unwrap_or_else(|| vec!["metadata.name".into()]);
                    for doc in &mut docs {
                        if kind
                            .map(|k| doc.get("kind").and_then(|v| v.as_str()) == Some(k))
                            .unwrap_or(true)
                        {
                            for field in &field_paths {
                                if field.trim().is_empty() {
                                    continue;
                                }
                                set_field_path(doc, field, value.clone());
                            }
                        }
                    }
                }
            }
        }
    }
    // commonAnnotations (own + components), incl. pod template.
    {
        let mut annotations = component_annotations.clone();
        if let Some(own) = kust.get("commonAnnotations").and_then(|v| v.as_object()) {
            for (k, v) in own {
                annotations.insert(k.clone(), v.clone());
            }
        }
        if !annotations.is_empty() {
            for doc in &mut docs {
                for (k, v) in &annotations {
                    doc["metadata"]["annotations"][k] = v.clone();
                    if doc.pointer("/spec/template/metadata").is_some() {
                        doc["spec"]["template"]["metadata"]["annotations"][k] = v.clone();
                    }
                }
            }
        }
    }
    // patches: strategic merge (patch file or inline) and JSON6902
    let mut patch_specs: Vec<Value> = Vec::new();
    if let Some(patches) = kust.get("patches").and_then(|v| v.as_array()) {
        patch_specs.extend(patches.iter().cloned());
    }
    if let Some(patches) = kust.get("patchesStrategicMerge").and_then(|v| v.as_array()) {
        for patch in patches {
            patch_specs.push(json!({"path": patch}));
        }
    }
    for spec in &patch_specs {
        let patch_text = if let Some(path) = spec.get("path").and_then(|v| v.as_str()) {
            check_contained(&dir.join(path))?;
            std::fs::read_to_string(dir.join(path))?
        } else {
            spec.get("patch")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        let target = spec.get("target");
        let matches = |doc: &Value| -> bool {
            let Some(target) = target else {
                // No target: patch doc itself names kind/name.
                return true;
            };
            let kind_ok = target
                .get("kind")
                .and_then(|v| v.as_str())
                .map(|k| doc.get("kind").and_then(|v| v.as_str()) == Some(k))
                .unwrap_or(true);
            let name_ok = target
                .get("name")
                .and_then(|v| v.as_str())
                .map(|n| {
                    obj_name(doc) == n || obj_name(doc).ends_with(n) || obj_name(doc).contains(n)
                })
                .unwrap_or(true);
            kind_ok && name_ok
        };
        // JSON6902 patch is a list of ops.
        if let Ok(ops) = crate::yaml::from_str::<Value>(&patch_text)
            && ops.is_array()
        {
            for doc in &mut docs {
                if matches(doc) {
                    apply_json6902(doc, &ops);
                }
            }
            continue;
        }
        if let Ok(patch_doc) = crate::yaml::from_str::<Value>(&patch_text) {
            for doc in &mut docs {
                let patch_kind = patch_doc.get("kind").and_then(|v| v.as_str());
                let patch_name = patch_doc.pointer("/metadata/name").and_then(|v| v.as_str());
                let identity_ok = target.is_some()
                    || (doc.get("kind").and_then(|v| v.as_str()) == patch_kind
                        && patch_name
                            .map(|n| obj_name(doc).contains(n))
                            .unwrap_or(true));
                if matches(doc) && identity_ok {
                    let saved_name = doc
                        .pointer("/metadata/name")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    strategic_merge(doc, &patch_doc);
                    // A strategic-merge patch names its target; it must
                    // not clobber a namePrefix/nameSuffix already applied.
                    if let Some(saved) = saved_name {
                        doc["metadata"]["name"] = Value::String(saved);
                    }
                }
            }
        }
    }
    visited.remove(&canonical);
    Ok(docs)
}

/// Strategic-merge style deep merge: objects merge, named lists
/// merge by name, $patch: delete removes.
pub fn strategic_merge(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (key, patch_val) in patch_map {
                if key == "$patch" {
                    continue;
                }
                if patch_val.get("$patch").and_then(|v| v.as_str()) == Some("delete") {
                    base_map.remove(key);
                    continue;
                }
                match base_map.get_mut(key) {
                    Some(existing) => strategic_merge(existing, patch_val),
                    None => {
                        base_map.insert(key.clone(), patch_val.clone());
                    }
                }
            }
        }
        (Value::Array(base_arr), Value::Array(patch_arr)) => {
            let named = patch_arr
                .iter()
                .all(|v| v.get("name").and_then(|n| n.as_str()).is_some());
            if named && !patch_arr.is_empty() {
                for patch_item in patch_arr {
                    let name = patch_item
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("");
                    if patch_item.get("$patch").and_then(|v| v.as_str()) == Some("delete") {
                        base_arr.retain(|v| v.get("name").and_then(|n| n.as_str()) != Some(name));
                        continue;
                    }
                    match base_arr
                        .iter_mut()
                        .find(|v| v.get("name").and_then(|n| n.as_str()) == Some(name))
                    {
                        Some(existing) => strategic_merge(existing, patch_item),
                        None => base_arr.push(patch_item.clone()),
                    }
                }
            } else {
                *base_arr = patch_arr.clone();
            }
        }
        (base, patch) => *base = patch.clone(),
    }
}

/// JSON6902 ops: add/replace/remove on JSON pointers.
pub fn apply_json6902(doc: &mut Value, ops: &Value) {
    let Some(ops) = ops.as_array() else { return };
    for op in ops {
        let kind = op.get("op").and_then(|v| v.as_str()).unwrap_or("");
        let path = op.get("path").and_then(|v| v.as_str()).unwrap_or("");
        let value = op.get("value").cloned().unwrap_or(Value::Null);
        if !matches!(kind, "add" | "replace" | "remove") {
            continue;
        }
        let segments_owned: Vec<String> = path
            .split('/')
            .filter(|s| !s.is_empty())
            .map(|s| s.replace("~1", "/").replace("~0", "~"))
            .collect();
        let segments: Vec<&str> = segments_owned.iter().map(|s| s.as_str()).collect();
        if segments.is_empty() {
            continue;
        }
        if segments
            .iter()
            .any(|s| s.parse::<usize>().map(|i| i > 10_000).unwrap_or(false))
        {
            continue;
        }
        let (last, parents) = segments.split_last().unwrap();
        let mut current: &mut Value = doc;
        for segment in parents {
            current = match current {
                Value::Object(map) => map.entry(segment.to_string()).or_insert_with(|| json!({})),
                Value::Array(arr) => {
                    let idx: usize = segment.parse().unwrap_or(0);
                    if idx >= arr.len() {
                        arr.resize(idx + 1, Value::Null);
                    }
                    &mut arr[idx]
                }
                _ => break,
            };
        }
        match current {
            Value::Object(map) => {
                if kind == "remove" {
                    map.remove(*last);
                } else {
                    map.insert(last.to_string(), value);
                }
            }
            Value::Array(arr) => {
                if *last == "-" {
                    arr.push(value);
                } else if let Ok(idx) = last.parse::<usize>() {
                    if kind == "remove" && idx < arr.len() {
                        arr.remove(idx);
                    } else if kind == "add" && idx <= arr.len() {
                        arr.insert(idx, value);
                    } else if idx < arr.len() {
                        arr[idx] = value;
                    }
                }
            }
            _ => {}
        }
    }
}

pub(crate) async fn cmd_kustomize(opts: &GlobalOpts) -> Result<()> {
    let dir = opts.rest.first().cloned().unwrap_or_else(|| ".".into());
    let docs = kustomize_build(std::path::Path::new(&dir))?;
    for (i, doc) in docs.iter().enumerate() {
        if i > 0 {
            println!("---");
        }
        print!("{}", crate::yaml::to_string(doc)?);
    }
    Ok(())
}

/// Minimal go-template: {{.field.path}}, {{range .items}}...{{end}},
/// {{printf "%s-%d" .metadata.name .spec.replicas}}, {{"\n"}}
pub fn go_template(template: &str, value: &Value) -> String {
    fn lookup(path: &str, value: &Value) -> String {
        let path = path.trim().trim_start_matches('.');
        if path.is_empty() {
            return value.to_string();
        }
        let mut current = value.clone();
        for part in path.split('.') {
            current = current.get(part).cloned().unwrap_or(Value::Null);
        }
        match current {
            Value::String(s) => s,
            Value::Null => "<no value>".into(),
            other => other.to_string(),
        }
    }
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find("}}") else {
            break;
        };
        let expr = rest[start + 2..start + end].trim();
        rest = &rest[start + end + 2..];
        if let Some(range_path) = expr.strip_prefix("range ") {
            // Find matching {{end}} (no nesting support beyond one level
            // of inner templates without range).
            if let Some(end_pos) = rest.find("{{end}}") {
                let body = &rest[..end_pos];
                let items = {
                    let path = range_path.trim().trim_start_matches('.');
                    let mut current = value.clone();
                    for part in path.split('.').filter(|s| !s.is_empty()) {
                        current = current.get(part).cloned().unwrap_or(Value::Null);
                    }
                    current.as_array().cloned().unwrap_or_default()
                };
                for item in &items {
                    out.push_str(&go_template(body, item));
                }
                rest = &rest[end_pos + "{{end}}".len()..];
            }
        } else if let Some(printf) = expr.strip_prefix("printf ") {
            // printf "%s %d" .a .b
            let mut parts = printf.splitn(2, ' ');
            let format = parts.next().unwrap_or("").trim_matches('"');
            let args: Vec<String> = parts
                .next()
                .unwrap_or("")
                .split_whitespace()
                .map(|a| lookup(a, value))
                .collect();
            let mut rendered = String::new();
            let mut arg_iter = args.iter();
            let mut chars = format.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '%' {
                    match chars.next() {
                        Some('s') | Some('d') | Some('v') => {
                            rendered.push_str(arg_iter.next().map(|s| s.as_str()).unwrap_or(""))
                        }
                        Some('%') => rendered.push('%'),
                        Some('n') => rendered.push('\n'),
                        _ => {}
                    }
                } else if c == '\\' && chars.peek() == Some(&'n') {
                    chars.next();
                    rendered.push('\n');
                } else {
                    rendered.push(c);
                }
            }
            out.push_str(&rendered);
        } else if expr.starts_with('"') {
            out.push_str(expr.trim_matches('"').replace("\\n", "\n").as_str());
        } else if let Some((func, arg)) = expr.split_once(' ') {
            let arg = arg.trim();
            let rendered = match func {
                "index" => {
                    // {{index .metadata.annotations "note"}} / {{index .items 0}}
                    let mut split = arg.rsplitn(2, ' ');
                    let key = split.next().unwrap_or("").trim();
                    let path = split.next().unwrap_or("").trim();
                    let mut current = value.clone();
                    for part in path
                        .trim_start_matches('.')
                        .split('.')
                        .filter(|s| !s.is_empty())
                    {
                        current = current.get(part).cloned().unwrap_or(Value::Null);
                    }
                    let found = if let Ok(idx) = key.parse::<usize>() {
                        current.as_array().and_then(|a| a.get(idx)).cloned()
                    } else {
                        current
                            .get(key.trim_matches('"').trim_matches('\''))
                            .cloned()
                    };
                    match found {
                        Some(Value::String(s)) => s,
                        Some(other) => other.to_string(),
                        None => "<no value>".into(),
                    }
                }
                "upper" => lookup(arg, value).to_uppercase(),
                "lower" => lookup(arg, value).to_lowercase(),
                "trim" => lookup(arg, value).trim().to_string(),
                "len" => {
                    let path = arg.trim_start_matches('.');
                    let mut current = value.clone();
                    for part in path.split('.').filter(|s| !s.is_empty()) {
                        current = current.get(part).cloned().unwrap_or(Value::Null);
                    }
                    match current {
                        Value::Array(arr) => arr.len().to_string(),
                        Value::String(s) => s.len().to_string(),
                        Value::Object(map) => map.len().to_string(),
                        _ => "0".into(),
                    }
                }
                "default" => {
                    let mut parts = arg.splitn(2, ' ');
                    let fallback = parts.next().unwrap_or("").trim_matches('"');
                    let field = parts.next().unwrap_or("");
                    let found = lookup(field, value);
                    if found.is_empty() || found == "<no value>" {
                        fallback.to_string()
                    } else {
                        found
                    }
                }
                _ => lookup(expr, value),
            };
            out.push_str(&rendered);
        } else {
            out.push_str(&lookup(expr, value));
        }
    }
    out.push_str(rest);
    out
}

pub(crate) async fn cmd_create_workload(opts: &GlobalOpts, kind: &str) -> Result<()> {
    let client = connect(opts).await?;
    // create svc clusterip|nodeport|loadbalancer|externalname NAME
    let (svc_subtype, name_idx) = if matches!(kind, "service" | "svc")
        && matches!(
            opts.rest.get(1).map(|s| s.to_lowercase()).as_deref(),
            Some("clusterip" | "nodeport" | "loadbalancer" | "externalname")
        ) {
        (opts.rest[1].to_lowercase(), 2)
    } else {
        (String::new(), 1)
    };
    let name = opts.rest.get(name_idx).cloned().unwrap_or_default();
    let image = opts.flag("--image").unwrap_or_else(|| "nginx".into());
    let replicas: i64 = opts
        .flag("--replicas")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let port_flag: Option<i64> = opts.flag("--port").and_then(|v| v.parse().ok());
    let port: i64 = port_flag.unwrap_or(80);
    let schedule = opts
        .flag("--schedule")
        .unwrap_or_else(|| "*/1 * * * *".into());
    let mut container = json!({"name": name, "image": image});
    if let Some(port) = port_flag
        && matches!(kind, "deployment" | "deploy" | "job" | "cronjob" | "cj")
    {
        container["ports"] = json!([{"containerPort": port}]);
    }
    if matches!(kind, "job" | "cronjob" | "cj") && !opts.after_dashdash.is_empty() {
        container["command"] = json!(opts.after_dashdash);
    }
    // create job NAME --from=cronjob/CJ: copy the CronJob's jobTemplate.
    if kind == "job"
        && let Some(from) = opts.flag("--from")
    {
        let cj_name = from
            .strip_prefix("cronjob/")
            .or_else(|| from.strip_prefix("cj/"))
            .ok_or_else(|| anyhow::anyhow!("error: --from must be cronjob/<name>"))?;
        let def = resolve_def(&client, "cronjobs").await?;
        let ns = scope_ns(opts, &def).map(|s| s.to_string());
        let cj = client.get(&def.gvr, ns.as_deref(), cj_name).await?;
        let spec = cj
            .pointer("/spec/jobTemplate/spec")
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("error: cronjob {cj_name} has no jobTemplate"))?;
        let obj = json!({
            "apiVersion": "batch/v1", "kind": "Job",
            "metadata": {"name": name, "annotations": {"cronjob.kubernetes.io/instantiate": "manual"}},
            "spec": spec
        });
        let job_def = resolve_def(&client, "jobs").await?;
        let created = create_maybe_dry(opts, &client, &job_def, ns.as_deref(), obj).await?;
        result_line(
            &job_def,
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
    let (resource, obj) = match kind {
        "deployment" | "deploy" => (
            "deployments",
            json!({
                "apiVersion": "apps/v1", "kind": "Deployment",
                "metadata": {"name": name, "labels": {"app": name}},
                "spec": {"replicas": replicas,
                         "selector": {"matchLabels": {"app": name}},
                         "template": {"metadata": {"labels": {"app": name}},
                                      "spec": {"containers": [container]}}}
            }),
        ),
        "job" => (
            "jobs",
            json!({
                "apiVersion": "batch/v1", "kind": "Job",
                "metadata": {"name": name},
                "spec": {"template": {"spec": {"containers": [container], "restartPolicy": "Never"}}}
            }),
        ),
        "cronjob" | "cj" => (
            "cronjobs",
            json!({
                "apiVersion": "batch/v1", "kind": "CronJob",
                "metadata": {"name": name},
                "spec": {"schedule": schedule,
                         "jobTemplate": {"spec": {"template": {"spec": {
                             "containers": [container], "restartPolicy": "OnFailure"}}}}}
            }),
        ),
        _ => {
            let mut ports: Vec<Value> = Vec::new();
            for tcp in opts.flag_all("--tcp") {
                let (p, target) = match tcp.split_once(':') {
                    Some((p, target)) => (
                        p.parse::<i64>().unwrap_or(80),
                        target.parse::<i64>().unwrap_or(80),
                    ),
                    None => {
                        let p = tcp.parse::<i64>().unwrap_or(80);
                        (p, p)
                    }
                };
                ports.push(json!({"port": p, "targetPort": target, "protocol": "TCP"}));
            }
            if ports.is_empty() && svc_subtype != "externalname" {
                ports.push(json!({"port": port, "targetPort": port}));
            }
            if let Some(node_port) = opts.flag("--node-port").and_then(|v| v.parse::<i64>().ok()) {
                if let Some(first) = ports.first_mut() {
                    first["nodePort"] = json!(node_port);
                } else {
                    ports.push(json!({"port": port, "targetPort": port, "nodePort": node_port}));
                }
            }
            let svc_type = match svc_subtype.as_str() {
                "nodeport" => "NodePort",
                "loadbalancer" => "LoadBalancer",
                "externalname" => "ExternalName",
                _ => "ClusterIP",
            };
            let mut spec = json!({"type": svc_type, "selector": {"app": name}});
            if !ports.is_empty() {
                spec["ports"] = json!(ports);
            }
            if svc_subtype == "externalname" {
                spec["externalName"] = json!(opts.flag("--external-name").unwrap_or_default());
                if let Some(map) = spec.as_object_mut() {
                    map.remove("selector");
                }
            }
            if let Some(cluster_ip) = opts.flag("--clusterip") {
                spec["clusterIP"] = json!(cluster_ip);
            }
            (
                "services",
                json!({
                    "apiVersion": "v1", "kind": "Service",
                    "metadata": {"name": name, "labels": {"app": name}},
                    "spec": spec
                }),
            )
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn field_paths_and_merge() {
        let mut doc = serde_json::json!({"spec":{"containers":[{"name":"a","image":"x:1"}]}});
        assert_eq!(
            get_field_path(&doc, "spec.containers.[name=a].image").unwrap(),
            "x:1"
        );
        set_field_path(
            &mut doc,
            "spec.containers.0.image",
            Value::String("y:2".into()),
        );
        assert_eq!(doc["spec"]["containers"][0]["image"], "y:2");
        let mut base = serde_json::json!({"a":1,"b":{"c":2}});
        strategic_merge(&mut base, &serde_json::json!({"b":{"d":3}}));
        assert_eq!(base["b"]["c"], 2);
        assert_eq!(base["b"]["d"], 3);
    }
}
