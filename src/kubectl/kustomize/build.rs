// SPDX-License-Identifier: Apache-2.0
//! kustomize build stages (split from kustomize.rs, #87).

use super::*;

/// Accumulators filled by `kustomize_load_components_resources`.
#[derive(Default)]
pub(crate) struct KustomizeLoad {
    pub docs: Vec<Value>,
    pub component_annotations: serde_json::Map<String, Value>,
    pub component_labels: Vec<Value>,
}

pub(crate) fn kustomize_load_components_resources(
    kust: &Value,
    dir: &std::path::Path,
    root: &std::path::Path,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
    depth: usize,
    check_contained: &dyn Fn(&std::path::Path) -> Result<()>,
    load: &mut KustomizeLoad,
) -> Result<()> {
    let KustomizeLoad {
        docs,
        component_annotations,
        component_labels,
    } = load;
    // components: directories with kind: Component kustomizations;
    // their resources/patches merge into this build.
    if let Some(components) = kust.get("components").and_then(|v| v.as_array()) {
        for component in components {
            if let Some(rel) = component.as_str() {
                // Directory refs are relative (../base is fine);
                // an absolute path would pull an arbitrary
                // directory's resources/generated secrets into
                // the build, outside the load restrictor.
                if std::path::Path::new(rel).is_absolute() {
                    bail!(
                        "error: component path must be relative: {}",
                        crate::ui::clean_text(rel)
                    );
                }
                let path = dir.join(rel);
                // Component fields (commonAnnotations etc.) apply to
                // the whole build, not just component resources.
                if let Some(comp_kust) =
                    ["kustomization.yaml", "kustomization.yml", "Kustomization"]
                        .iter()
                        .map(|n| path.join(n))
                        .find(|p| p.exists())
                        .and_then(|p| read_kustomize_text(&p).ok())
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
            if std::path::Path::new(rel).is_absolute() && dir.join(rel).is_dir() {
                bail!(
                    "error: resource path must be relative: {}",
                    crate::ui::clean_text(rel)
                );
            }
            let path = dir.join(rel);
            if path.is_dir() {
                docs.extend(kustomize_build_inner(&path, root, visited, depth + 1)?);
            } else {
                check_contained(&path)?;
                let text = read_kustomize_text(&path)?;
                for value in crate::yaml::from_str_multiple::<Value>(&text)? {
                    if !value.is_null() {
                        docs.push(value);
                    }
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn kustomize_apply_transforms(
    kust: &Value,
    docs: &mut [Value],
    component_labels: &[Value],
) -> (String, String, Option<String>) {
    let prefix = kust
        .get("namePrefix")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let suffix = kust
        .get("nameSuffix")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let namespace = kust.get("namespace").and_then(|v| v.as_str());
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
    for doc in docs.iter_mut() {
        kustomize_transform_doc(doc, kust, component_labels);
    }
    if !name_mapping.is_empty() {
        kustomize_rewrite_refs(docs, &name_mapping);
    }
    (
        prefix.to_string(),
        suffix.to_string(),
        namespace.map(|s| s.to_string()),
    )
}

fn kustomize_transform_doc(doc: &mut Value, kust: &Value, component_labels: &[Value]) {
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
    for doc in std::iter::once(doc) {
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
                // commonLabels also lands in a Service's flat
                // spec.selector map (#119), like `labels` does.
                if doc.get("kind").and_then(|v| v.as_str()) == Some("Service")
                    && doc.pointer("/spec/selector").is_some_and(|s| s.is_object())
                {
                    doc["spec"]["selector"][k] = v.clone();
                }
            }
        }
        // Modern labels: [{pairs, includeSelectors, includeTemplates}]
        let mut label_sets: Vec<Value> = component_labels.to_vec();
        if let Some(labels) = kust.get("labels").and_then(|v| v.as_array()) {
            label_sets.extend(labels.iter().cloned());
        }
        for label_set in &label_sets {
            let include_selectors = label_set
                .get("includeSelectors")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            // Upstream kustomize (verified vs kubectl v1.32.2):
            // includeTemplates and includeSelectors both default
            // to false; only an explicit true opts in (#50).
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
        kustomize_transform_images(doc, images);
    }
}

fn kustomize_transform_images(doc: &mut Value, images: Option<&Vec<Value>>) {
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

fn kustomize_rewrite_refs(docs: &mut [Value], name_mapping: &[(String, String)]) {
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
        for doc in docs.iter_mut() {
            rewrite_name_refs(doc, name_mapping);
        }
    }
}

pub(crate) fn kustomize_generators(
    kust: &Value,
    dir: &std::path::Path,
    check_contained: &dyn Fn(&std::path::Path) -> Result<()>,
    docs: &mut Vec<Value>,
    prefix: &str,
    suffix: &str,
    namespace: Option<&str>,
) -> Result<()> {
    let mut generated_names: Vec<(String, String)> = Vec::new();
    let ctx = KustomizeGenCtx {
        kust,
        dir,
        check_contained,
        prefix,
        suffix,
        namespace,
    };
    // configMapGenerator / secretGenerator
    for (field, kind) in [
        ("configMapGenerator", "ConfigMap"),
        ("secretGenerator", "Secret"),
    ] {
        kustomize_generator_kind(&ctx, docs, field, kind, &mut generated_names)?;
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
        for doc in docs.iter_mut() {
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
    Ok(())
}

/// Generator inputs shared by configMap/secret generation:
/// the kustomization, its directory, and name transforms.
struct KustomizeGenCtx<'a> {
    kust: &'a Value,
    dir: &'a std::path::Path,
    check_contained: &'a (dyn Fn(&std::path::Path) -> Result<()> + 'a),
    prefix: &'a str,
    suffix: &'a str,
    namespace: Option<&'a str>,
}

fn kustomize_generator_kind(
    ctx: &KustomizeGenCtx<'_>,
    docs: &mut Vec<Value>,
    field: &str,
    kind: &str,
    generated_names: &mut Vec<(String, String)>,
) -> Result<()> {
    if let Some(generators) = ctx.kust.get(field).and_then(|v| v.as_array()) {
        for generator in generators {
            kustomize_generator_one(ctx, generator, docs, kind, generated_names)?;
        }
    }
    Ok(())
}

fn kustomize_generator_one(
    ctx: &KustomizeGenCtx<'_>,
    generator: &Value,
    docs: &mut Vec<Value>,
    kind: &str,
    generated_names: &mut Vec<(String, String)>,
) -> Result<()> {
    let (kust, dir, check_contained) = (ctx.kust, ctx.dir, ctx.check_contained);
    let (prefix, suffix, namespace) = (ctx.prefix, ctx.suffix, ctx.namespace);
    let name = generator.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let mut data = kustomize_generator_data(generator, dir, check_contained)?;
    // behavior: merge|replace|create against a base generator
    // output of the same kind/name (#119): merge/replace must
    // not append a duplicate with its own hash.
    let behavior = generator
        .get("behavior")
        .and_then(|v| v.as_str())
        .unwrap_or("create");
    let existing_idx = kustomize_generator_existing(docs, kind, name, prefix, suffix);
    if behavior == "create" && generator.get("behavior").is_some() && existing_idx.is_some() {
        bail!("error: {kind} {name} already exists (behavior: create)");
    }
    if behavior == "merge"
        && let Some(idx) = existing_idx
        && let Some(existing_data) = docs[idx].get("data").and_then(|v| v.as_object()).cloned()
    {
        data = kustomize_generator_merge_data(kind, existing_data, data);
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
        let source = if kind == "Secret" { &encoded } else { &data };
        let suffix_hash = kustomize_generator_hash_suffix(kind, &secret_type, source);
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
    // generatorOptions + per-generator options labels/annotations.
    kustomize_generator_apply_options(&mut obj, kust, generator);
    generated_names.push((name.to_string(), final_name.clone()));
    if matches!(behavior, "merge" | "replace")
        && let Some(idx) = existing_idx
    {
        let old_name = obj_name(&docs[idx]).to_string();
        // Keep base metadata (labels/annotations/namespace) that
        // the overlay generator did not override.
        if let Some(old_meta) = docs[idx]
            .get("metadata")
            .and_then(|v| v.as_object())
            .cloned()
        {
            for (k, v) in old_meta {
                if k != "name" && obj["metadata"].get(&k).is_none() {
                    obj["metadata"][&k] = v;
                }
            }
        }
        if old_name != final_name {
            generated_names.push((old_name, final_name.clone()));
        }
        docs[idx] = obj;
    } else {
        docs.push(obj);
    }
    Ok(())
}

fn kustomize_generator_existing(
    docs: &[Value],
    kind: &str,
    name: &str,
    prefix: &str,
    suffix: &str,
) -> Option<usize> {
    docs.iter().position(|doc| {
        doc.get("kind").and_then(|v| v.as_str()) == Some(kind) && {
            let actual = obj_name(doc);
            actual == name
                || actual == format!("{prefix}{name}{suffix}")
                || actual.starts_with(&format!("{name}-"))
                || actual.contains(&format!("-{name}-"))
                || actual.ends_with(&format!("-{name}"))
        }
    })
}

fn kustomize_generator_merge_data(
    kind: &str,
    existing_data: serde_json::Map<String, Value>,
    data: serde_json::Map<String, Value>,
) -> serde_json::Map<String, Value> {
    let mut merged = serde_json::Map::new();
    for (k, v) in existing_data {
        // Secret data is base64 on the wire; merge in plain.
        let plain = if kind == "Secret" {
            v.as_str()
                .and_then(crate::util::base64_decode)
                .map(String::from_utf8_lossy_owned)
                .unwrap_or_else(|| v.as_str().unwrap_or("").to_string())
        } else {
            v.as_str().unwrap_or("").to_string()
        };
        merged.insert(k, Value::String(plain));
    }
    for (k, v) in data {
        merged.insert(k, v);
    }
    merged
}

fn kustomize_generator_hash_suffix(
    kind: &str,
    secret_type: &str,
    source: &serde_json::Map<String, Value>,
) -> String {
    let mut sorted_data = serde_json::Map::new();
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
    let hash_input = serde_json::to_string(&Value::Object(hash_obj)).unwrap_or_default();
    let hex = sha256_hex(hash_input.as_bytes());
    hex.chars()
        .take(10)
        .map(|c| match c {
            '0' => 'g',
            '1' => 'h',
            '3' => 'k',
            'a' => 'm',
            'e' => 't',
            other => other,
        })
        .collect()
}

fn kustomize_generator_apply_options(obj: &mut Value, kust: &Value, generator: &Value) {
    for options in [kust.get("generatorOptions"), generator.get("options")]
        .into_iter()
        .flatten()
    {
        for (field, meta) in [("labels", "labels"), ("annotations", "annotations")] {
            if let Some(pairs) = options.get(field).and_then(|v| v.as_object()) {
                for (k, v) in pairs {
                    obj["metadata"][meta][k] = v.clone();
                }
            }
        }
    }
}

fn kustomize_generator_data(
    generator: &Value,
    dir: &std::path::Path,
    check_contained: &dyn Fn(&std::path::Path) -> Result<()>,
) -> Result<serde_json::Map<String, Value>> {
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
                let content = read_kustomize_text(&dir.join(&path))?;
                data.insert(key, Value::String(content));
            }
        }
    }
    if let Some(envs) = generator.get("envs").and_then(|v| v.as_array()) {
        for env_file in envs {
            if let Some(env_file) = env_file.as_str()
                && check_contained(&dir.join(env_file)).is_ok()
                && let Ok(content) = read_kustomize_text(&dir.join(env_file))
            {
                for line in content.lines() {
                    if let Some((k, v)) = line.split_once('=') {
                        data.insert(k.trim().into(), Value::String(v.trim().into()));
                    }
                }
            }
        }
    }
    Ok(data)
}

fn resolve_index(index: i64, len: usize) -> Option<usize> {
    let idx = if index < 0 { len as i64 + index } else { index };
    usize::try_from(idx).ok().filter(|i| *i < len)
}

pub(crate) fn kustomize_replacements(kust: &Value, docs: &mut [Value]) -> Result<()> {
    // replacements: source field -> target fields. Selection is
    // by kind/group/version/name/namespace/label+annotation
    // selectors (name is exact modulo namePrefix/hash renaming);
    // source.options delimiter/index and target.options.create
    // are honored (#119).
    if let Some(replacements) = kust.get("replacements").and_then(|v| v.as_array()) {
        for replacement in replacements {
            let source_value = replacement_source_value(replacement.get("source"), docs)?;
            if let (Some(value), Some(targets)) = (
                source_value,
                replacement.get("targets").and_then(|v| v.as_array()),
            ) {
                for target in targets {
                    replacement_apply_target(target, &value, docs)?;
                }
            }
        }
    }
    Ok(())
}

fn replacement_select_matches(select: Option<&Value>, doc: &Value) -> bool {
    let Some(select) = select else { return true };
    // Reuse target matching, but name here is not a regex:
    // strip it and check separately.
    let mut probe = select.clone();
    let name = probe
        .as_object_mut()
        .and_then(|m| m.remove("name"))
        .and_then(|v| v.as_str().map(str::to_string));
    if !kustomize_target_matches(&probe, doc) {
        return false;
    }
    match name {
        None => true,
        Some(n) => {
            let actual = obj_name(doc);
            actual == n
                || actual.ends_with(&format!("-{n}"))
                || actual.starts_with(&format!("{n}-"))
                || actual.contains(&format!("-{n}-"))
        }
    }
}

fn replacement_source_value(source: Option<&Value>, docs: &[Value]) -> Result<Option<Value>> {
    let Some(src) = source else { return Ok(None) };
    let field = src
        .get("fieldPath")
        .and_then(|v| v.as_str())
        .unwrap_or("metadata.name");
    let Some(mut value) = (if let Some(value) = src.get("value") {
        Some(value.clone())
    } else {
        docs.iter()
            .find(|doc| replacement_select_matches(Some(src), doc))
            .and_then(|doc| get_field_path(doc, field).cloned())
    }) else {
        return Ok(None);
    };
    // options: {delimiter, index} picks one piece of a
    // delimited string (or one array element). #137: source
    // index is strict — negative/out-of-bounds is an error,
    // never a wrap to the last piece or an empty value.
    if let Some(options) = src.get("options") {
        if let Some(delimiter) = options.get("delimiter").and_then(|v| v.as_str())
            && let Some(text) = value.as_str()
            && !delimiter.is_empty()
        {
            let parts: Vec<&str> = text.split(delimiter).collect();
            let index = options.get("index").and_then(|v| v.as_i64()).unwrap_or(0);
            let Some(piece) = usize::try_from(index).ok().and_then(|i| parts.get(i)) else {
                bail!("options.index {index} is out of bounds for value {text}");
            };
            value = Value::String(piece.to_string());
        } else if let Some(index) = options.get("index").and_then(|v| v.as_i64())
            && let Some(arr) = value.as_array()
        {
            let Some(elem) = usize::try_from(index).ok().and_then(|i| arr.get(i)) else {
                bail!("options.index {index} is out of bounds for source array");
            };
            value = elem.clone();
        }
    }
    Ok(Some(value))
}

fn replacement_apply_target(target: &Value, value: &Value, docs: &mut [Value]) -> Result<()> {
    let select = target.get("select");
    let create = target
        .pointer("/options/create")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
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
    for doc in docs.iter_mut() {
        if replacement_select_matches(select, doc) {
            for field in &field_paths {
                if field.trim().is_empty() {
                    continue;
                }
                // Without create:true a missing
                // field is left alone (upstream
                // errors; silently inventing the
                // field is the bug in #119).
                if !create && get_field_path(doc, field).is_none() {
                    continue;
                }
                // targets[].options.{delimiter,index}:
                // replace only one delimited piece
                // (or array element) of the existing
                // value, e.g. image tag in
                // repo/app:v1 -> repo/app:v2 (#132).
                let mut new_value = value.clone();
                let delimiter = target
                    .pointer("/options/delimiter")
                    .and_then(|v| v.as_str())
                    .filter(|d| !d.is_empty());
                let index = target.pointer("/options/index").and_then(|v| v.as_i64());
                if let Some(existing) = get_field_path(doc, field).cloned() {
                    if let (Some(delimiter), Some(text), Some(replacement)) =
                        (delimiter, existing.as_str(), value.as_str())
                    {
                        // #137 upstream: target index < 0
                        // prepends, index past the end appends,
                        // otherwise replace that piece.
                        let index = index.unwrap_or(0);
                        let mut parts: Vec<&str> = text.split(delimiter).collect();
                        if index < 0 {
                            new_value = Value::String(format!("{replacement}{delimiter}{text}"));
                        } else if (index as usize) >= parts.len() {
                            new_value = Value::String(format!("{text}{delimiter}{replacement}"));
                        } else {
                            parts[index as usize] = replacement;
                            new_value = Value::String(parts.join(delimiter));
                        }
                    } else if let (Some(index), Some(arr)) = (index, existing.as_array()) {
                        let mut arr = arr.clone();
                        let idx = resolve_index(index, arr.len());
                        let Some(slot) = idx.and_then(|i| arr.get_mut(i)) else {
                            bail!("replacements: target index {index} out of range for {field}");
                        };
                        *slot = value.clone();
                        new_value = Value::Array(arr);
                    }
                }
                set_field_path(doc, field, new_value);
            }
        }
    }
    Ok(())
}

/// `replicas: [{name, count}]`, `vars: [{name, objref, fieldref}]`
/// (`$(VAR)` substitution), and `sortOptions: {order: legacy|fifo}`
/// (#119). Called after patches/replacements.
pub(crate) fn kustomize_replicas_vars_sort(kust: &Value, docs: &mut [Value]) {
    kustomize_replicas(kust, docs);
    kustomize_vars(kust, docs);
    kustomize_sort_legacy(kust, docs);
}

fn kustomize_replicas(kust: &Value, docs: &mut [Value]) {
    if let Some(replicas) = kust.get("replicas").and_then(|v| v.as_array()) {
        for entry in replicas {
            let Some(name) = entry.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(count) = entry.get("count").and_then(|v| v.as_i64()) else {
                continue;
            };
            for doc in docs.iter_mut() {
                let actual = obj_name(doc).to_string();
                if actual == name
                    || actual.ends_with(&format!("-{name}"))
                    || actual.starts_with(&format!("{name}-"))
                {
                    doc["spec"]["replicas"] = json!(count);
                }
            }
        }
    }
}

fn kustomize_vars(kust: &Value, docs: &mut [Value]) {
    if let Some(vars) = kust.get("vars").and_then(|v| v.as_array()) {
        let mut substitutions: Vec<(String, String)> = Vec::new();
        for var in vars {
            let Some(name) = var.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let objref = var.get("objref");
            let kind = objref.and_then(|o| o.get("kind")).and_then(|v| v.as_str());
            let obj_name_want = objref.and_then(|o| o.get("name")).and_then(|v| v.as_str());
            let field = var
                .pointer("/fieldref/fieldpath")
                .and_then(|v| v.as_str())
                .unwrap_or("metadata.name");
            if let Some(value) = docs
                .iter()
                .find(|doc| {
                    kind.map(|k| doc.get("kind").and_then(|v| v.as_str()) == Some(k))
                        .unwrap_or(true)
                        && obj_name_want
                            .map(|n| {
                                let actual = obj_name(doc);
                                actual == n
                                    || actual.ends_with(&format!("-{n}"))
                                    || actual.starts_with(&format!("{n}-"))
                            })
                            .unwrap_or(true)
                })
                .and_then(|doc| get_field_path(doc, field))
                .and_then(|v| v.as_str().map(str::to_string))
            {
                substitutions.push((format!("$({name})"), value));
            }
        }
        fn substitute(value: &mut Value, subs: &[(String, String)]) {
            match value {
                Value::String(text) => {
                    for (from, to) in subs {
                        if text.contains(from.as_str()) {
                            *text = text.replace(from.as_str(), to);
                        }
                    }
                }
                Value::Array(arr) => arr.iter_mut().for_each(|v| substitute(v, subs)),
                Value::Object(map) => map.values_mut().for_each(|v| substitute(v, subs)),
                _ => {}
            }
        }
        if !substitutions.is_empty() {
            for doc in docs.iter_mut() {
                substitute(doc, &substitutions);
            }
        }
    }
}

fn kustomize_sort_legacy(kust: &Value, docs: &mut [Value]) {
    // sortOptions.order: legacy = kustomize's kind ordering;
    // fifo (and absent) keep build order.
    if kust.pointer("/sortOptions/order").and_then(|v| v.as_str()) == Some("legacy") {
        const ORDER: &[&str] = &[
            "Namespace",
            "NetworkPolicy",
            "ResourceQuota",
            "LimitRange",
            "PodSecurityPolicy",
            "PodDisruptionBudget",
            "ServiceAccount",
            "Secret",
            "SecretList",
            "ConfigMap",
            "StorageClass",
            "PersistentVolume",
            "PersistentVolumeClaim",
            "CustomResourceDefinition",
            "ClusterRole",
            "ClusterRoleBinding",
            "Role",
            "RoleBinding",
            "Service",
            "DaemonSet",
            "Pod",
            "ReplicationController",
            "ReplicaSet",
            "Deployment",
            "DeploymentConfig",
            "HorizontalPodAutoscaler",
            "StatefulSet",
            "Job",
            "CronJob",
            "IngressClass",
            "Ingress",
            "APIService",
        ];
        docs.sort_by(|a, b| {
            let rank = |doc: &Value| {
                ORDER
                    .iter()
                    .position(|k| Some(*k) == doc.get("kind").and_then(|v| v.as_str()))
                    .unwrap_or(ORDER.len())
            };
            rank(a)
                .cmp(&rank(b))
                .then_with(|| obj_name(a).cmp(obj_name(b)))
        });
    }
}

/// Patch/replacement target matching: kind, group, version,
/// name (regex when it carries metacharacters, e.g. `^app-.*`),
/// namespace, and label/annotation selectors. A selector-only
/// target must NOT match every resource (#119).
pub(crate) fn kustomize_target_matches(target: &Value, doc: &Value) -> bool {
    let field_ok = |key: &str, actual: Option<&str>| {
        target
            .get(key)
            .and_then(|v| v.as_str())
            .map(|want| actual == Some(want))
            .unwrap_or(true)
    };
    let api = doc.get("apiVersion").and_then(|v| v.as_str()).unwrap_or("");
    let (group, version) = match api.split_once('/') {
        Some((g, v)) => (g, v),
        None => ("", api),
    };
    if !field_ok("kind", doc.get("kind").and_then(|v| v.as_str()))
        || !field_ok("group", Some(group))
        || !field_ok("version", Some(version))
        || !field_ok(
            "namespace",
            doc.pointer("/metadata/namespace").and_then(|v| v.as_str()),
        )
    {
        return false;
    }
    if let Some(name) = target.get("name").and_then(|v| v.as_str()) {
        let actual = obj_name(doc);
        // Upstream target.name is a regex (`web` matches anywhere,
        // `^app-.*` anchors); substring matching broke anchors.
        let ok = crate::util::cached_regex(name)
            .map(|re| re.is_match(actual))
            .unwrap_or(actual == name);
        if !ok {
            return false;
        }
    }
    for (key, field) in [
        ("labelSelector", "/metadata/labels"),
        ("annotationSelector", "/metadata/annotations"),
    ] {
        if let Some(sel) = target.get(key).and_then(|v| v.as_str()) {
            let labels = doc.pointer(field).cloned().unwrap_or_else(|| json!({}));
            if !selector_matches(sel, &labels) {
                return false;
            }
        }
    }
    true
}

pub(crate) fn kustomize_annotations_patches(
    kust: &Value,
    dir: &std::path::Path,
    check_contained: &dyn Fn(&std::path::Path) -> Result<()>,
    docs: &mut [Value],
    component_annotations: &serde_json::Map<String, Value>,
) -> Result<()> {
    // commonAnnotations (own + components), incl. pod template.
    {
        let mut annotations = component_annotations.clone();
        if let Some(own) = kust.get("commonAnnotations").and_then(|v| v.as_object()) {
            for (k, v) in own {
                annotations.insert(k.clone(), v.clone());
            }
        }
        if !annotations.is_empty() {
            for doc in docs.iter_mut() {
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
    // patchesJson6902: [{target, path|patch}] — same spec shape
    // as `patches` with a JSON6902 op list (#119).
    if let Some(patches) = kust.get("patchesJson6902").and_then(|v| v.as_array()) {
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
            read_kustomize_text(&dir.join(path))?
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
            kustomize_target_matches(target, doc)
        };
        // JSON6902 patch is a list of ops.
        if let Ok(ops) = crate::yaml::from_str::<Value>(&patch_text)
            && ops.is_array()
        {
            for doc in docs.iter_mut() {
                if matches(doc) {
                    apply_json6902(doc, &ops);
                }
            }
            continue;
        }
        if let Ok(patch_doc) = crate::yaml::from_str::<Value>(&patch_text) {
            for doc in docs.iter_mut() {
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn replacements_copy_source_value_to_targets() {
        let kust = json!({"replacements": [{
            "source": {"value": "v2"},
            "targets": [{"select": {"kind": "Deployment"},
                         "fieldPaths": ["spec.template.spec.containers.0.image"]}]
        }]});
        let mut docs = vec![json!({"kind": "Deployment", "metadata": {"name": "web"},
            "spec": {"template": {"spec": {"containers": [{"name": "web", "image": "v1"}]}}}})];
        kustomize_replacements(&kust, &mut docs).unwrap();
        assert_eq!(
            docs[0]
                .pointer("/spec/template/spec/containers/0/image")
                .unwrap(),
            "v2"
        );
        // No replacements key: no-op.
        kustomize_replacements(&json!({}), &mut docs).unwrap();
    }
    #[test]
    fn target_selectors_and_name_regex() {
        let fe = json!({"kind": "Deployment", "apiVersion": "apps/v1",
            "metadata": {"name": "app-web", "labels": {"tier": "frontend"},
                         "annotations": {"team": "a"}}});
        let be = json!({"kind": "Deployment", "apiVersion": "apps/v1",
            "metadata": {"name": "app-api", "labels": {"tier": "backend"}}});
        // Selector-only target matches only the labelled resource.
        let t = json!({"labelSelector": "tier=frontend"});
        assert!(kustomize_target_matches(&t, &fe));
        assert!(!kustomize_target_matches(&t, &be));
        let t = json!({"annotationSelector": "team=a"});
        assert!(kustomize_target_matches(&t, &fe));
        assert!(!kustomize_target_matches(&t, &be));
        // Name is a regex.
        assert!(kustomize_target_matches(&json!({"name": "^app-.*"}), &fe));
        assert!(!kustomize_target_matches(&json!({"name": "^web-.*"}), &fe));
        assert!(kustomize_target_matches(
            &json!({"kind": "Deployment", "group": "apps", "version": "v1"}),
            &fe
        ));
        assert!(!kustomize_target_matches(&json!({"group": "batch"}), &fe));
    }

    #[test]
    fn replacements_name_delimiter_create_dotted_key() {
        let kust = json!({"replacements": [{
            "source": {"value": "host.example.com:8443",
                       "options": {"delimiter": ":", "index": 0}},
            "targets": [{
                "select": {"kind": "Deployment", "name": "web"},
                "fieldPaths": ["metadata.annotations.[replaced.host]"],
                "options": {"create": true}
            }]
        }]});
        let mut docs = vec![
            json!({"kind": "Deployment", "metadata": {"name": "web"}}),
            json!({"kind": "Deployment", "metadata": {"name": "api"}}),
        ];
        kustomize_replacements(&kust, &mut docs).unwrap();
        assert_eq!(
            docs[0]
                .pointer("/metadata/annotations/replaced.host")
                .unwrap(),
            "host.example.com"
        );
        assert!(docs[1].pointer("/metadata/annotations").is_none());
        // Without create, a missing field is not invented.
        let kust = json!({"replacements": [{
            "source": {"value": "x"},
            "targets": [{"select": {"kind": "Deployment"},
                         "fieldPaths": ["metadata.annotations.new"]}]
        }]});
        kustomize_replacements(&kust, &mut docs).unwrap();
        assert!(docs[0].pointer("/metadata/annotations/new").is_none());
    }

    #[test]
    fn replacements_target_delimiter_index() {
        // #137 upstream semantics: target index -1 prepends,
        // index past the end appends (not last-piece / error).
        for (index, want) in [
            (1, "repo/app:v2.0"),
            (-1, "v2.0:repo/app:v1.0"),
            (99, "repo/app:v1.0:v2.0"),
            (0, "v2.0/app:v1.0"),
        ] {
            let kust = json!({"replacements": [{
                "source": {"value": "v2.0"},
                "targets": [{"select": {"kind": "Deployment"},
                             "fieldPaths": ["spec.template.spec.containers.0.image"],
                             "options": {"delimiter": ":", "index": index}}]
            }]});
            // index 0 replaces "repo/app" piece.
            let want = if index == 0 { "v2.0:v1.0" } else { want };
            let mut docs = vec![json!({"kind": "Deployment", "metadata": {"name": "web"},
                "spec": {"template": {"spec": {"containers": [
                    {"name": "web", "image": "repo/app:v1.0"}]}}}})];
            kustomize_replacements(&kust, &mut docs).unwrap();
            assert_eq!(
                docs[0]
                    .pointer("/spec/template/spec/containers/0/image")
                    .unwrap(),
                want,
                "index={index}"
            );
        }
        // Exact #137 shapes: target -1 prepends, 99 appends.
        for (index, want) in [(-1, "NEW-a-b"), (99, "a-b-NEW")] {
            let kust = json!({"replacements": [{
                "source": {"value": "NEW"},
                "targets": [{"select": {"kind": "Deployment"},
                             "fieldPaths": ["metadata.name"],
                             "options": {"delimiter": "-", "index": index}}]}]});
            let mut docs = vec![json!({"kind": "Deployment", "metadata": {"name": "a-b"}})];
            kustomize_replacements(&kust, &mut docs).unwrap();
            assert_eq!(docs[0]["metadata"]["name"], want, "index={index}");
        }
        // Source index -1 / out of bounds errors (#137), it does
        // not wrap to the last piece or yield an empty string.
        for index in [-1, 99] {
            let kust = json!({"replacements": [{
                "source": {"value": "a/b/c",
                           "options": {"delimiter": "/", "index": index}},
                "targets": [{"select": {"kind": "Deployment"},
                             "fieldPaths": ["metadata.name"]}]}]});
            let mut docs = vec![json!({"kind": "Deployment", "metadata": {"name": "web"}})];
            assert!(
                kustomize_replacements(&kust, &mut docs).is_err(),
                "source index={index}"
            );
        }
    }

    #[test]
    fn replicas_vars_sort_options() {
        let kust = json!({
            "replicas": [{"name": "web", "count": 3}],
            "vars": [{"name": "SVC", "objref": {"kind": "Service", "name": "web-svc"}}],
            "sortOptions": {"order": "legacy"}
        });
        let mut docs = vec![
            json!({"kind": "Deployment", "metadata": {"name": "web"},
                   "spec": {"replicas": 1, "template": {"spec": {"containers": [
                       {"name": "c", "args": ["--host=$(SVC)"]}]}}}}),
            json!({"kind": "Service", "metadata": {"name": "web-svc"}}),
            json!({"kind": "Namespace", "metadata": {"name": "prod"}}),
        ];
        kustomize_replicas_vars_sort(&kust, &mut docs);
        assert_eq!(docs[0]["kind"], "Namespace");
        assert_eq!(docs[1]["kind"], "Service");
        assert_eq!(docs[2].pointer("/spec/replicas").unwrap(), 3);
        assert_eq!(
            docs[2]
                .pointer("/spec/template/spec/containers/0/args/0")
                .unwrap(),
            "--host=web-svc"
        );
    }

    #[test]
    fn generator_merge_replace_and_options() {
        let dir = std::env::temp_dir().join(format!("kust-gen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("base")).unwrap();
        std::fs::create_dir_all(dir.join("overlay")).unwrap();
        std::fs::write(
            dir.join("base/kustomization.yaml"),
            "configMapGenerator:\n- name: cfg\n  literals: [A=1, B=2]\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("overlay/kustomization.yaml"),
            "resources: [../base]\ngeneratorOptions:\n  labels: {env: prod}\n  annotations: {team: a}\nconfigMapGenerator:\n- name: cfg\n  behavior: merge\n  literals: [B=override, C=3]\n",
        )
        .unwrap();
        let docs = kustomize_build(&dir.join("overlay")).unwrap();
        let cms: Vec<_> = docs.iter().filter(|d| d["kind"] == "ConfigMap").collect();
        assert_eq!(cms.len(), 1, "{docs:?}");
        assert_eq!(cms[0]["data"], json!({"A": "1", "B": "override", "C": "3"}));
        assert_eq!(cms[0].pointer("/metadata/labels/env").unwrap(), "prod");
        assert_eq!(cms[0].pointer("/metadata/annotations/team").unwrap(), "a");
        // replace drops base keys.
        std::fs::write(
            dir.join("overlay/kustomization.yaml"),
            "resources: [../base]\nconfigMapGenerator:\n- name: cfg\n  behavior: replace\n  literals: [Z=9]\n",
        )
        .unwrap();
        let docs = kustomize_build(&dir.join("overlay")).unwrap();
        let cms: Vec<_> = docs.iter().filter(|d| d["kind"] == "ConfigMap").collect();
        assert_eq!(cms.len(), 1);
        assert_eq!(cms[0]["data"], json!({"Z": "9"}));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
