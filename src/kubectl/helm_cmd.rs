// SPDX-License-Identifier: Apache-2.0
//! kubectl::helm_cmd — split from the former monolithic kubectl.rs.

use super::*;

pub(crate) async fn helm_releases(
    client: &crate::client::KubeClient,
    namespace: Option<&str>,
) -> Result<Vec<Value>> {
    let def = resolve_def(client, "secrets").await?;
    let secrets = client
        .list_label_selector(&def.gvr, namespace, "owner=helm")
        .await?;
    let mut releases = Vec::new();
    for secret in secrets {
        let data = secret
            .pointer("/data/release")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        // secret data is base64 of the payload string
        let payload = String::from_utf8_lossy(&crate::helm::b64_decode(data)).to_string();
        if let Some(release) = crate::helm::decode_release_payload(payload.trim()) {
            let secret_name = secret
                .pointer("/metadata/name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let secret_ns = secret
                .pointer("/metadata/namespace")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let label_owner = secret
                .pointer("/metadata/labels/owner")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let rel_name = release.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let rel_ns = release
                .get("namespace")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let rel_version = release.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
            let expected = format!("sh.helm.release.v1.{rel_name}.v{rel_version}");
            if label_owner == "helm" && secret_name == expected && secret_ns == rel_ns {
                releases.push(release);
            }
        }
    }
    releases.sort_by_key(|r| r.get("version").and_then(|v| v.as_u64()).unwrap_or(0));
    Ok(releases)
}

pub(crate) fn helm_latest(releases: &[Value], name: &str) -> Option<Value> {
    releases
        .iter()
        .filter(|r| r.get("name").and_then(|v| v.as_str()) == Some(name))
        .max_by_key(|r| r.get("version").and_then(|v| v.as_u64()).unwrap_or(0))
        .cloned()
}

pub(crate) async fn helm_store_release(
    client: &crate::client::KubeClient,
    release: &Value,
) -> Result<()> {
    let name = release.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let namespace = release
        .get("namespace")
        .and_then(|v| v.as_str())
        .unwrap_or("default");
    let version = release.get("version").and_then(|v| v.as_u64()).unwrap_or(1);
    let status = release
        .pointer("/info/status")
        .and_then(|v| v.as_str())
        .unwrap_or("deployed");
    let payload = crate::helm::release_payload(release);
    let secret = json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {
            "name": format!("sh.helm.release.v1.{name}.v{version}"),
            "namespace": namespace,
            "labels": {
                "owner": "helm",
                "name": name,
                "status": status,
                "version": version.to_string(),
            }
        },
        "type": "helm.sh/release.v1",
        "data": {"release": crate::helm::b64_encode(payload.as_bytes())}
    });
    let def = resolve_def(client, "secrets").await?;
    let _ = client
        .delete(
            &def.gvr,
            Some(namespace),
            &format!("sh.helm.release.v1.{name}.v{version}"),
        )
        .await;
    client.create(&def.gvr, Some(namespace), secret).await?;
    Ok(())
}

pub(crate) fn split_set_pairs(pair: &str) -> Vec<String> {
    // Split on commas not inside {list} and not escaped with \,
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut chars = pair.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next() {
                    if next == ',' {
                        cur.push(',');
                    } else {
                        cur.push(c);
                        cur.push(next);
                    }
                }
            }
            '{' => {
                depth += 1;
                cur.push(c);
            }
            '}' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub(crate) fn parse_set_value(raw: &str) -> Value {
    if raw.starts_with('{') && raw.ends_with('}') && raw.len() >= 2 {
        return Value::Array(
            split_set_pairs(&raw[1..raw.len() - 1])
                .iter()
                .map(|item| parse_set_value(item))
                .collect(),
        );
    }
    crate::yaml::from_str(raw).unwrap_or(Value::String(raw.into()))
}

pub(crate) fn helm_user_values(opts: &GlobalOpts) -> Result<Value> {
    let mut values = json!({});
    // -f/--values in CLI order (later files win).
    let files = if opts.ordered_values.is_empty() {
        opts.flag_all("--values")
            .into_iter()
            .chain(opts.filename.iter().cloned())
            .collect::<Vec<_>>()
    } else {
        opts.ordered_values.clone()
    };
    for file in files {
        let text = std::fs::read_to_string(&file)
            .map_err(|e| anyhow::anyhow!("Error: open {file}: {e}"))?;
        let overlay: Value = crate::yaml::from_str(&text)?;
        if !overlay.is_null() {
            values = crate::helm::merge_values(&values, &overlay);
        }
    }
    for pair in opts.flag_all("--set") {
        for item in split_set_pairs(&pair) {
            if let Some((key, value)) = item.split_once('=') {
                crate::helm::set_value_parsed(&mut values, key, parse_set_value(value));
            }
        }
    }
    for pair in opts
        .flag_all("--set-string")
        .into_iter()
        .chain(opts.flag_all("--set-literal"))
    {
        for item in split_set_pairs(&pair) {
            if let Some((key, value)) = item.split_once('=') {
                crate::helm::set_value_parsed(&mut values, key, Value::String(value.into()));
            }
        }
    }
    for pair in opts.flag_all("--set-json") {
        for item in split_set_pairs(&pair) {
            if let Some((key, value)) = item.split_once('=') {
                let parsed: Value = serde_json::from_str(value)
                    .map_err(|e| anyhow::anyhow!("Error: --set-json {key}: {e}"))?;
                crate::helm::set_value_parsed(&mut values, key, parsed);
            }
        }
    }
    for pair in opts.flag_all("--set-file") {
        for item in split_set_pairs(&pair) {
            if let Some((key, file)) = item.split_once('=') {
                let content = std::fs::read_to_string(file)
                    .map_err(|e| anyhow::anyhow!("Error: open {file}: {e}"))?;
                crate::helm::set_value_parsed(&mut values, key, Value::String(content));
            }
        }
    }
    Ok(values)
}

pub(crate) fn helm_values(opts: &GlobalOpts, chart: &crate::helm::Chart) -> Result<Value> {
    helm_values_with_base(opts, chart, None)
}

pub(crate) fn helm_values_with_base(
    opts: &GlobalOpts,
    chart: &crate::helm::Chart,
    base: Option<Value>,
) -> Result<Value> {
    let mut values = chart.values.clone();
    if let Some(base) = base {
        values = crate::helm::merge_values(&values, &base);
    }
    let user_values = helm_user_values(opts)?;
    if user_values
        .as_object()
        .map(|o| !o.is_empty())
        .unwrap_or(true)
    {
        values = crate::helm::merge_values(&values, &user_values);
    }
    if let Some(schema) = &chart.values_schema {
        let definitions = schema
            .get("$defs")
            .or_else(|| schema.get("definitions"))
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let errors = validate_schema(&values, schema, &definitions, "values");
        if !errors.is_empty() {
            bail!(
                "Error: values don't meet the specifications of the schema(s) in the following chart(s):\n{}:\n{}",
                chart.name,
                errors.join("\n")
            );
        }
    }
    Ok(values)
}

/// Helm hook annotations on one rendered object.
pub(crate) fn hook_events(object: &Value) -> Vec<String> {
    object
        .pointer("/metadata/annotations/helm.sh~1hook")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .split(',')
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .collect()
}

pub(crate) fn hook_weight(object: &Value) -> i64 {
    object
        .pointer("/metadata/annotations/helm.sh~1hook-weight")
        .and_then(|v| v.as_str())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// helm.sh/hook-delete-policy values (before-hook-creation,
/// hook-succeeded, hook-failed); empty means Helm's default.
pub(crate) fn hook_delete_policies(object: &Value) -> Vec<String> {
    object
        .pointer("/metadata/annotations/helm.sh~1hook-delete-policy")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .split(',')
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .collect()
}

/// `helm.sh/resource-policy: keep` objects survive uninstall/prune.
pub(crate) fn resource_policy_keep(object: &Value) -> bool {
    object
        .pointer("/metadata/annotations/helm.sh~1resource-policy")
        .and_then(|v| v.as_str())
        == Some("keep")
}

/// Stamp Helm ownership metadata on a regular (non-hook) resource,
/// matching upstream Helm: hooks are created without it, since they
/// are not tracked as part of the release. Existing labels and
/// annotations are preserved; the ownership keys are overwritten.
pub(crate) fn stamp_ownership(object: &mut Value, release_name: &str, release_namespace: &str) {
    if !hook_events(object).is_empty() {
        return;
    }
    if !object["metadata"].is_object() {
        object["metadata"] = json!({});
    }
    if !object["metadata"]["labels"].is_object() {
        object["metadata"]["labels"] = json!({});
    }
    if !object["metadata"]["annotations"].is_object() {
        object["metadata"]["annotations"] = json!({});
    }
    object["metadata"]["labels"]["app.kubernetes.io/managed-by"] = json!("Helm");
    object["metadata"]["annotations"]["meta.helm.sh/release-name"] = json!(release_name);
    object["metadata"]["annotations"]["meta.helm.sh/release-namespace"] = json!(release_namespace);
}

/// Namespace to address an object in: its own metadata.namespace,
/// falling back to the release namespace for namespaced resources
/// that do not carry one (the common case in rendered manifests).
/// Cluster-scoped resources have no namespace.
pub(crate) fn object_namespace(
    object: &Value,
    namespaced: bool,
    release_namespace: &str,
) -> Option<String> {
    if !namespaced {
        return None;
    }
    Some(
        object
            .pointer("/metadata/namespace")
            .and_then(|v| v.as_str())
            .unwrap_or(release_namespace)
            .to_string(),
    )
}

/// `--atomic` implies `--wait` in Helm.
pub(crate) fn wait_enabled(wait: bool, atomic: bool) -> bool {
    wait || atomic
}

/// Parse a Helm `--timeout` value (plain seconds, or an s/m/h
/// suffix) into seconds; anything unparsable keeps Helm's 5m default.
pub(crate) fn parse_timeout_secs(raw: Option<&str>) -> u64 {
    let Some(raw) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return 300;
    };
    let (digits, multiplier) = match raw.chars().last() {
        Some('s') => (&raw[..raw.len() - 1], 1),
        Some('m') => (&raw[..raw.len() - 1], 60),
        Some('h') => (&raw[..raw.len() - 1], 3600),
        _ => (raw, 1),
    };
    digits
        .parse::<u64>()
        .map(|v| {
            v.saturating_mul(multiplier)
                .min(crate::client::MAX_DURATION_SECS as u64)
        })
        .unwrap_or(300)
}

/// Identity of a manifest object for rollback bookkeeping. The
/// namespace falls back to the release namespace so a rendered
/// object without metadata.namespace matches its stored-manifest
/// counterpart.
pub(crate) fn object_key(object: &Value, release_namespace: &str) -> String {
    format!(
        "{}/{}/{}/{}",
        object
            .get("apiVersion")
            .and_then(|v| v.as_str())
            .unwrap_or(""),
        object.get("kind").and_then(|v| v.as_str()).unwrap_or(""),
        object
            .pointer("/metadata/namespace")
            .and_then(|v| v.as_str())
            .unwrap_or(release_namespace),
        object
            .pointer("/metadata/name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
    )
}

/// Objects an atomic rollback must delete: everything created by a
/// failed install, or — on a failed upgrade — only the created
/// objects that were not part of the previous revision (the rest
/// are restored by re-applying the previous manifest).
/// `helm.sh/resource-policy: keep` objects always survive.
pub(crate) fn rollback_deletions(
    created: &[Value],
    previous: Option<&[Value]>,
    release_namespace: &str,
) -> Vec<Value> {
    let previous_keys: std::collections::HashSet<String> = previous
        .unwrap_or_default()
        .iter()
        .map(|object| object_key(object, release_namespace))
        .collect();
    created
        .iter()
        .rev()
        .filter(|object| !resource_policy_keep(object))
        .filter(|object| !previous_keys.contains(&object_key(object, release_namespace)))
        .cloned()
        .collect()
}

/// Phase ordering for install/upgrade apply: pre-hooks, regular
/// resources, post-hooks. Other hooks (test/delete/rollback) are
/// filtered out by `hook_runs_for` before sorting matters.
pub(crate) fn hook_phase(object: &Value) -> u8 {
    let hooks = hook_events(object);
    if hooks
        .iter()
        .any(|h| h == "pre-install" || h == "pre-upgrade")
    {
        0
    } else if hooks
        .iter()
        .any(|h| h == "post-install" || h == "post-upgrade")
    {
        2
    } else {
        1
    }
}

/// Does this object run during `operation`
/// (install|upgrade|uninstall|test)? Non-hook objects always run on
/// install/upgrade; hooks only on their named lifecycle event.
pub(crate) fn hook_runs_for(object: &Value, operation: &str) -> bool {
    let hooks = hook_events(object);
    if hooks.is_empty() {
        return matches!(operation, "install" | "upgrade");
    }
    let wanted: &[&str] = match operation {
        "install" => &["pre-install", "post-install"],
        "upgrade" => &["pre-upgrade", "post-upgrade"],
        "uninstall" => &["pre-delete", "post-delete"],
        "test" => &["test", "test-success"],
        "rollback" => &["pre-rollback", "post-rollback"],
        _ => &[],
    };
    hooks.iter().any(|h| wanted.contains(&h.as_str()))
}

/// Sort apply order: phase, then hook-weight ascending, then name
/// (Helm sorts hooks by weight, then kind/name for determinism).
pub(crate) fn sort_apply_objects(objects: &mut [Value]) {
    objects.sort_by(|a, b| {
        hook_phase(a)
            .cmp(&hook_phase(b))
            .then_with(|| hook_weight(a).cmp(&hook_weight(b)))
            .then_with(|| {
                a.pointer("/metadata/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .cmp(
                        b.pointer("/metadata/name")
                            .and_then(|v| v.as_str())
                            .unwrap_or(""),
                    )
            })
    });
}

/// CRDs are install-only in Helm: an existing CRD is never upgraded
/// or deleted by install/upgrade/uninstall.
pub(crate) fn crd_action(exists: bool) -> &'static str {
    if exists { "skip-existing" } else { "create" }
}

/// Split rendered output into YAML documents on `---` separator
/// lines, preserving each document's text (#73: a file mixing a
/// regular resource and a hook must be classified per document,
/// not per file).
pub(crate) fn split_manifest_docs(rendered: &str) -> Vec<String> {
    let mut docs = Vec::new();
    let mut current: Vec<String> = Vec::new();
    for line in rendered.lines() {
        let trimmed = line.trim_end();
        if trimmed == "---" || trimmed.starts_with("--- ") || trimmed.starts_with("---#") {
            if !current.is_empty() {
                docs.push(current.join("\n"));
                current = Vec::new();
            }
            if let Some(rest) = trimmed.strip_prefix("---#") {
                current.push(format!("#{rest}"));
            } else if let Some(rest) = trimmed.strip_prefix("--- ")
                && !rest.trim().is_empty()
            {
                current.push(rest.to_string());
            }
        } else {
            current.push(line.to_string());
        }
    }
    if !current.is_empty() {
        docs.push(current.join("\n"));
    }
    docs
}

/// Job hook outcome from live status (#73): only the `Failed`
/// condition means failure — `status.failed >= 1` with
/// `backoffLimit > 0` may still be retried by the controller.
pub(crate) fn job_hook_outcome(live: &Value) -> Option<bool> {
    let conditions = live
        .pointer("/status/conditions")
        .and_then(|v| v.as_array());
    let has_condition = |kind: &str| {
        conditions
            .map(|cs| {
                cs.iter().any(|c| {
                    c.get("type").and_then(|v| v.as_str()) == Some(kind)
                        && c.get("status").and_then(|v| v.as_str()) == Some("True")
                })
            })
            .unwrap_or(false)
    };
    if has_condition("Complete")
        || live
            .pointer("/status/succeeded")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            >= 1
    {
        Some(true)
    } else if has_condition("Failed") {
        Some(false)
    } else {
        None
    }
}

pub(crate) fn helm_apply_manifests(manifests: &[(String, String)]) -> Vec<Value> {
    let mut objects = Vec::new();
    for (_, rendered) in manifests {
        for doc in rendered.split("\n---") {
            let doc = doc.trim().trim_start_matches("---").trim();
            if doc.is_empty() {
                continue;
            }
            if let Ok(value) = crate::yaml::from_str::<Value>(doc)
                && value.is_object()
                && value.get("kind").is_some()
            {
                objects.push(value);
            }
        }
    }
    objects
}

pub(crate) async fn helm_load_chart_ref(
    chart_ref: &str,
    opts: &GlobalOpts,
) -> Result<crate::helm::Chart> {
    if chart_ref.starts_with("oci://") {
        return crate::helm::load_oci_chart(
            chart_ref,
            &crate::helm::OciOpts {
                version: opts.flag("--version"),
                plain_http: opts.has("--plain-http"),
                username: opts.flag("--username"),
                password: opts.flag("--password"),
            },
        );
    }
    let path = std::path::Path::new(chart_ref);
    if path.exists() {
        return crate::helm::load_chart(path);
    }
    // repo/chart form: resolve from cached index, download tgz
    if let Some((repo, chart_name)) = chart_ref.split_once('/')
        && valid_name(repo)
        && valid_name(chart_name)
    {
        let cache = helm_cache_dir();
        let index_text = std::fs::read_to_string(cache.join(format!("{repo}-index.yaml")))
            .map_err(|_| {
                anyhow::anyhow!("Error: repo \"{repo}\" not found; run helm repo add/update")
            })?;
        let index: Value = crate::yaml::from_str(&index_text)?;
        let entry = index
            .pointer(&format!("/entries/{chart_name}"))
            .and_then(|v| v.as_array())
            .and_then(|v| v.first())
            .ok_or_else(|| anyhow::anyhow!("Error: chart \"{chart_ref}\" not found"))?;
        let url = entry
            .get("urls")
            .and_then(|v| v.as_array())
            .and_then(|v| v.first())
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("Error: chart has no download URL"))?;
        let full_url = if url.starts_with("http") {
            url.to_string()
        } else {
            // relative to repo URL from repositories.yaml
            let repos_text = std::fs::read_to_string(helm_config_dir().join("repositories.yaml"))
                .unwrap_or_default();
            let repos: Value = crate::yaml::from_str(&repos_text).unwrap_or(json!({}));
            let base = repos["repositories"]
                .as_array()
                .and_then(|list| {
                    list.iter()
                        .find(|r| r.get("name").and_then(|v| v.as_str()) == Some(repo))
                })
                .and_then(|r| r.get("url").and_then(|v| v.as_str()).map(|s| s.to_string()))
                .unwrap_or_default();
            format!(
                "{}/{}",
                base.trim_end_matches('/'),
                url.trim_start_matches('/')
            )
        };
        if !full_url.starts_with("https://") {
            bail!("Error: chart URL must be https");
        }
        // Private random dir: the verified archive must not be
        // swappable between digest check and load (#65 TOCTOU).
        let dir_guard = crate::fsutil::private_temp_dir("helm-chart-dl")?;
        let tmp = dir_guard.path().join("chart.tgz");
        let status = tokio::process::Command::new("curl")
            .args([
                "-fsSL",
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--max-time",
                "120",
                "-o",
                &tmp.to_string_lossy(),
                "--",
                &full_url,
            ])
            .env_remove("KUBE_OXIDE_TOKEN")
            .status()
            .await?;
        if !status.success() {
            bail!("Error: downloading chart {chart_ref} failed");
        }
        let digest = entry
            .get("digest")
            .and_then(|v| v.as_str())
            .filter(|d| d.len() == 64 && d.chars().all(|c| c.is_ascii_hexdigit()))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "Error: chart index entry for {chart_ref} has no valid sha256 digest"
                )
            })?;
        let bytes = std::fs::read(&tmp)?;
        let actual = sha256_hex(&bytes);
        if actual != digest.to_lowercase() {
            bail!("Error: chart digest verification failed for {chart_ref}");
        }
        // Unpack from the verified buffer, not the path (#76).
        let chart = crate::helm::load_chart_bytes(&bytes);
        drop(dir_guard);
        return chart;
    }
    crate::helm::load_chart(path)
}

pub(crate) fn context_namespace(opts: &GlobalOpts) -> Option<String> {
    let path = kubeconfig_paths(opts)
        .into_iter()
        .next()
        .unwrap_or_default();
    let text = std::fs::read_to_string(path).ok()?;
    let config: Value = crate::yaml::from_str(&text).ok()?;
    let current = opts.context.clone().or_else(|| {
        config
            .get("current-context")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    })?;
    config
        .get("contexts")?
        .as_array()?
        .iter()
        .find(|c| c.get("name").and_then(|v| v.as_str()) == Some(current.as_str()))?
        .pointer("/context/namespace")?
        .as_str()
        .map(|s| s.to_string())
}

pub(crate) async fn helm_prune(
    client: &crate::client::KubeClient,
    old_manifest: &str,
    new_manifests: &[(String, String)],
    namespace: &str,
) {
    let key = |object: &Value| {
        format!(
            "{}/{}/{}",
            object.get("kind").and_then(|v| v.as_str()).unwrap_or(""),
            object
                .pointer("/metadata/namespace")
                .and_then(|v| v.as_str())
                .unwrap_or(namespace),
            object
                .pointer("/metadata/name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
        )
    };
    let new_keys: std::collections::HashSet<String> = helm_apply_manifests(new_manifests)
        .iter()
        .map(&key)
        .collect();
    for object in helm_apply_manifests(&[("manifest".into(), old_manifest.to_string())]) {
        if new_keys.contains(&key(&object)) || resource_policy_keep(&object) {
            continue;
        }
        if let Ok(def) = def_for_object(client, &object).await {
            let name = object
                .pointer("/metadata/name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let obj_ns = object
                .pointer("/metadata/namespace")
                .and_then(|v| v.as_str())
                .or(if def.namespaced {
                    Some(namespace)
                } else {
                    None
                });
            let _ = client.delete(&def.gvr, obj_ns, name).await;
        }
    }
}

/// Undo a failed `--atomic` install/upgrade. With no previous
/// revision (install), the objects created by this run are deleted.
/// With a previous revision (upgrade), its manifest is re-applied
/// to restore the prior state and created objects that were not in
/// it are deleted. Best effort: every step is attempted and the
/// first error is returned.
pub(crate) async fn helm_atomic_rollback(
    client: &crate::client::KubeClient,
    created: &[Value],
    previous: Option<&Value>,
    release_name: &str,
    namespace: &str,
) -> Result<()> {
    let previous_objects = previous.map(|prev| {
        helm_apply_manifests(&[(
            "manifest".into(),
            prev.get("manifest")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        )])
    });
    let mut first_error: Option<anyhow::Error> = None;
    if let Some(objects) = &previous_objects {
        for mut object in objects.iter().cloned() {
            if !hook_events(&object).is_empty() {
                continue;
            }
            let result = async {
                let def = def_for_object(client, &object).await?;
                if def.namespaced && object.pointer("/metadata/namespace").is_none() {
                    object["metadata"]["namespace"] = json!(namespace);
                }
                stamp_ownership(&mut object, release_name, namespace);
                let name = object
                    .pointer("/metadata/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let obj_ns = object_namespace(&object, def.namespaced, namespace);
                match client.get(&def.gvr, obj_ns.as_deref(), &name).await {
                    Ok(existing_obj) => {
                        object["metadata"]["resourceVersion"] = existing_obj
                            .pointer("/metadata/resourceVersion")
                            .cloned()
                            .unwrap_or(Value::Null);
                        client
                            .replace(&def.gvr, obj_ns.as_deref(), &name, object)
                            .await?;
                    }
                    Err(_) => {
                        client.create(&def.gvr, obj_ns.as_deref(), object).await?;
                    }
                }
                Ok::<(), anyhow::Error>(())
            }
            .await;
            if let Err(error) = result
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
    }
    for object in rollback_deletions(created, previous_objects.as_deref(), namespace) {
        let result = async {
            let def = def_for_object(client, &object).await?;
            let name = object
                .pointer("/metadata/name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let obj_ns = object_namespace(&object, def.namespaced, namespace);
            client.delete(&def.gvr, obj_ns.as_deref(), name).await
        }
        .await;
        if let Err(error) = result
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }
    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Wait for a hook Job/Pod to complete; other kinds succeed on create.
/// Returns Ok(true)=succeeded, Ok(false)=failed.
pub(crate) async fn helm_wait_hook(
    client: &crate::client::KubeClient,
    def: &crate::resource::ResourceDef,
    ns: Option<&str>,
    name: &str,
    kind: &str,
    timeout_secs: u64,
) -> Result<bool> {
    if kind != "Job" && kind != "Pod" {
        return Ok(true);
    }
    let deadline = std::time::Instant::now()
        .checked_add(std::time::Duration::from_secs(timeout_secs.max(1)))
        .unwrap_or_else(std::time::Instant::now);
    loop {
        let live = client.get(&def.gvr, ns, name).await?;
        let done = if kind == "Job" {
            job_hook_outcome(&live)
        } else {
            match live.pointer("/status/phase").and_then(|v| v.as_str()) {
                Some("Succeeded") => Some(true),
                Some("Failed") => Some(false),
                _ => None,
            }
        };
        if let Some(ok) = done {
            return Ok(ok);
        }
        if std::time::Instant::now() > deadline {
            bail!("Error: timed out waiting for hook {kind}/{name}");
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// Apply one hook object, wait for completion, honor hook-delete-policy.
pub(crate) async fn helm_run_one_hook(
    client: &crate::client::KubeClient,
    mut object: Value,
    namespace: &str,
    timeout_secs: u64,
) -> Result<()> {
    let def = def_for_object(client, &object).await?;
    if def.namespaced && object.pointer("/metadata/namespace").is_none() {
        object["metadata"]["namespace"] = json!(namespace);
    }
    let name = object
        .pointer("/metadata/name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let kind = object
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let obj_ns = object_namespace(&object, def.namespaced, namespace);
    let policies = hook_delete_policies(&object);
    if policies.iter().any(|p| p == "before-hook-creation") {
        let _ = client.delete(&def.gvr, obj_ns.as_deref(), &name).await;
        // wait briefly for deletion so recreate does not conflict
        for _ in 0..20 {
            if client
                .get(&def.gvr, obj_ns.as_deref(), &name)
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
    match client.get(&def.gvr, obj_ns.as_deref(), &name).await {
        Ok(existing) => {
            // Jobs are immutable; delete+recreate existing hook jobs.
            if kind == "Job" {
                let _ = client.delete(&def.gvr, obj_ns.as_deref(), &name).await;
                for _ in 0..40 {
                    if client
                        .get(&def.gvr, obj_ns.as_deref(), &name)
                        .await
                        .is_err()
                    {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                client
                    .create(&def.gvr, obj_ns.as_deref(), object.clone())
                    .await?;
            } else {
                let mut updated = object.clone();
                updated["metadata"]["resourceVersion"] = existing
                    .pointer("/metadata/resourceVersion")
                    .cloned()
                    .unwrap_or(Value::Null);
                client
                    .replace(&def.gvr, obj_ns.as_deref(), &name, updated)
                    .await?;
            }
        }
        Err(_) => {
            client
                .create(&def.gvr, obj_ns.as_deref(), object.clone())
                .await?;
        }
    }
    let succeeded =
        helm_wait_hook(client, &def, obj_ns.as_deref(), &name, &kind, timeout_secs).await?;
    let should_delete = if succeeded {
        policies.iter().any(|p| p == "hook-succeeded")
    } else {
        policies.iter().any(|p| p == "hook-failed")
    };
    if should_delete {
        let _ = client.delete(&def.gvr, obj_ns.as_deref(), &name).await;
    }
    if !succeeded {
        bail!("Error: hook {kind}/{name} failed");
    }
    Ok(())
}

/// Run stored hooks for an operation (e.g. pre-delete/post-delete).
pub(crate) async fn helm_run_stored_hooks(
    client: &crate::client::KubeClient,
    release: &Value,
    operation: &str,
    namespace: &str,
    timeout_secs: u64,
) -> Result<()> {
    let Some(hooks) = release.get("hooks").and_then(|v| v.as_array()) else {
        return Ok(());
    };
    let mut objects = Vec::new();
    for hook in hooks {
        let events: Vec<String> = hook
            .get("events")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|e| e.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let wanted = events.iter().any(|e| e == operation);
        if !wanted {
            continue;
        }
        if let Some(manifest) = hook.get("manifest").and_then(|v| v.as_str()) {
            objects.extend(helm_apply_manifests(&[(
                "hook".into(),
                manifest.to_string(),
            )]));
        }
    }
    sort_apply_objects(&mut objects);
    for object in objects {
        // manifest may contain multiple docs; only run matching hooks
        if hook_events(&object).iter().any(|e| e == operation) {
            helm_run_one_hook(client, object, namespace, timeout_secs).await?;
        }
    }
    Ok(())
}

/// Wait for a CRD to become Established so discovery can serve it.
pub(crate) async fn helm_wait_crd_established(
    client: &crate::client::KubeClient,
    def: &crate::resource::ResourceDef,
    name: &str,
) -> Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if let Ok(live) = client.get(&def.gvr, None, name).await {
            let established = live
                .pointer("/status/conditions")
                .and_then(|v| v.as_array())
                .map(|cs| {
                    cs.iter().any(|c| {
                        c.get("type").and_then(|v| v.as_str()) == Some("Established")
                            && c.get("status").and_then(|v| v.as_str()) == Some("True")
                    })
                })
                .unwrap_or(false);
            if established {
                return Ok(());
            }
        }
        if std::time::Instant::now() > deadline {
            bail!("Error: timed out waiting for CRD {name} to become Established");
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

pub(crate) async fn cmd_helm(opts: &GlobalOpts) -> Result<()> {
    crate::helm::set_capabilities(opts.flag("--kube-version"), opts.flag_all("--api-versions"));
    let sub = opts.rest.first().cloned().unwrap_or_default();
    let args: Vec<String> = positionals(&opts.rest[1.min(opts.rest.len())..]);
    let namespace = opts
        .namespace
        .clone()
        .unwrap_or_else(|| context_namespace(opts).unwrap_or_else(|| "default".into()));
    match sub.as_str() {
        "template" | "lint" | "show" => {
            let chart_path = args.last().cloned().unwrap_or_default();
            let chart = helm_load_chart_ref(&chart_path, opts).await?;
            if sub == "show" {
                let what = if args.len() > 1 {
                    args[0].as_str()
                } else {
                    "chart"
                };
                match what {
                    "chart" => print!("{}", chart.chart_yaml),
                    "values" => print!(
                        "{}",
                        crate::yaml::to_string(&chart.values).unwrap_or_default()
                    ),
                    "readme" => print!("{}", chart.readme),
                    "crds" => {
                        for crd in &chart.crds {
                            println!("---");
                            print!("{crd}");
                            if !crd.ends_with('\n') {
                                println!();
                            }
                        }
                    }
                    "all" => {
                        print!("{}", chart.chart_yaml);
                        println!("---");
                        print!(
                            "{}",
                            crate::yaml::to_string(&chart.values).unwrap_or_default()
                        );
                        if !chart.readme.is_empty() {
                            println!("---");
                            print!("{}", chart.readme);
                        }
                    }
                    other => bail!("Error: unknown command \"{other}\" for \"helm show\""),
                }
                return Ok(());
            }
            let release_name = if args.len() > 1 {
                args[0].clone()
            } else {
                "release-name".into()
            };
            let values = helm_values(opts, &chart)?;
            let include_tests = sub == "template" && !opts.has("--skip-tests");
            let manifests = crate::helm::render_chart_opts(
                &chart,
                &release_name,
                &namespace,
                &values,
                1,
                false,
                include_tests,
            )?;
            if sub == "lint" {
                println!("==> Linting {}", chart_path);
                let mut errors = Vec::new();
                // SemVer version check
                let version_parts: Vec<&str> =
                    chart.version.trim_start_matches('v').split('.').collect();
                if version_parts.len() != 3
                    || version_parts
                        .iter()
                        .any(|part| part.parse::<u64>().is_err())
                {
                    errors.push(format!(
                        "[ERROR] Chart.yaml: version '{}' is not a valid SemVer",
                        chart.version
                    ));
                }
                if chart.name.is_empty() {
                    errors.push("[ERROR] Chart.yaml: name is required".into());
                }
                let dir_name = std::path::Path::new(&chart_path)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                if !dir_name.is_empty()
                    && dir_name != chart.name
                    && !chart_path.ends_with(".tgz")
                    && !chart_path.ends_with(".tar.gz")
                {
                    println!(
                        "[WARNING] Chart.yaml: directory name ({dir_name}) and chart name ({}) must be the same",
                        chart.name
                    );
                }
                for (path, rendered) in &manifests {
                    if path.ends_with("NOTES.txt") {
                        continue;
                    }
                    for doc in rendered.split("\n---") {
                        let doc = doc.trim().trim_start_matches("---").trim();
                        if doc.is_empty() {
                            continue;
                        }
                        if let Err(e) = crate::yaml::from_str::<Value>(doc) {
                            errors.push(format!("[ERROR] {path}: {e}"));
                        }
                    }
                }
                for error in &errors {
                    println!("{error}");
                }
                println!("[INFO] Chart.yaml: icon is recommended");
                if errors.is_empty() {
                    println!("\n1 chart(s) linted, 0 chart(s) failed");
                    return Ok(());
                }
                println!("\n1 chart(s) linted, 1 chart(s) failed");
                bail!("Error: 1 chart(s) linted, 1 chart(s) failed");
            }
            let show_only = opts.flag_all("--show-only");
            let output_dir = opts.flag("--output-dir");
            if opts.has("--include-crds") {
                for crd in &chart.crds {
                    println!("---");
                    print!("{crd}");
                    if !crd.ends_with('\n') {
                        println!();
                    }
                }
            }
            for (path, rendered) in manifests {
                if path.ends_with("NOTES.txt") {
                    continue;
                }
                if !show_only.is_empty()
                    && !show_only
                        .iter()
                        .any(|want| path == *want || path == format!("templates/{want}"))
                {
                    continue;
                }
                if let Some(dir) = &output_dir {
                    let out_path = std::path::Path::new(dir).join(&chart.name).join(&path);
                    if let Some(parent) = out_path.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(&out_path, &rendered)?;
                    println!("wrote {}", out_path.display());
                    continue;
                }
                println!("---\n# Source: {}/{path}", chart.name);
                print!("{rendered}");
                if !rendered.ends_with('\n') {
                    println!();
                }
            }
            Ok(())
        }
        "install" | "upgrade" => {
            let (release_name, chart_path) = if opts.has("--generate-name") && args.len() == 1 {
                let suffix: String = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| format!("{}", d.as_secs() % 100000))
                    .unwrap_or_default();
                (format!("release-{suffix}"), args[0].clone())
            } else if args.len() >= 2 {
                (args[0].clone(), args[1].clone())
            } else {
                bail!("error: helm {sub} requires RELEASE CHART");
            };
            let chart = helm_load_chart_ref(&chart_path, opts).await?;
            let client = connect(opts).await?;
            let existing = helm_releases(&client, Some(&namespace)).await?;
            let latest = helm_latest(&existing, &release_name);
            let reuse_base = if opts.has("--reuse-values") {
                latest.as_ref().and_then(|r| r.get("config").cloned())
            } else {
                None
            };
            let values = helm_values_with_base(opts, &chart, reuse_base)?;
            if sub == "install" && latest.is_some() && !opts.has("--replace") {
                bail!("Error: cannot re-use a name that is still in use");
            }
            if sub == "upgrade" && latest.is_none() && !opts.has("--install") {
                bail!("Error: \"{release_name}\" has no deployed releases");
            }
            let revision = latest
                .as_ref()
                .and_then(|r| r.get("version").and_then(|v| v.as_u64()))
                .unwrap_or(0)
                + 1;
            let manifests = crate::helm::render_chart(
                &chart,
                &release_name,
                &namespace,
                &values,
                revision,
                revision > 1,
            )?;
            let notes = manifests
                .iter()
                .find(|(path, _)| path.ends_with("NOTES.txt"))
                .map(|(_, content)| content.clone())
                .unwrap_or_default();
            let mut hook_entries: Vec<Value> = Vec::new();
            let mut manifest_parts: Vec<String> = Vec::new();
            for (path, rendered) in &manifests {
                if path.ends_with("NOTES.txt") {
                    continue;
                }
                // Classify per YAML document, not per file (#73): a
                // template mixing a regular resource and a hook
                // keeps the regular resource in the release manifest.
                for doc in split_manifest_docs(rendered) {
                    if doc.trim().is_empty()
                        || doc
                            .lines()
                            .all(|line| line.trim().is_empty() || line.trim().starts_with('#'))
                    {
                        continue;
                    }
                    let objects = helm_apply_manifests(&[(path.clone(), doc.clone())]);
                    let hook_object = objects
                        .iter()
                        .find(|o| o.pointer("/metadata/annotations/helm.sh~1hook").is_some());
                    if let Some(object) = hook_object {
                        let events: Vec<Value> = object
                            .pointer("/metadata/annotations/helm.sh~1hook")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .split(',')
                            .map(|e| Value::String(e.trim().to_string()))
                            .collect();
                        hook_entries.push(json!({
                            "name": object.pointer("/metadata/name").and_then(|v| v.as_str()).unwrap_or(""),
                            "kind": object.get("kind").and_then(|v| v.as_str()).unwrap_or(""),
                            "path": path,
                            "manifest": doc,
                            "events": events,
                        }));
                    } else {
                        manifest_parts.push(format!("---\n# Source: {}/{path}\n{doc}", chart.name));
                    }
                }
            }
            let manifest_text = manifest_parts.join("\n");
            if opts.dry_run.is_some() {
                println!("{manifest_text}");
                return Ok(());
            }
            if opts.has("--create-namespace") {
                let def = resolve_def(&client, "namespaces").await?;
                let _ = client
                    .create(
                        &def.gvr,
                        None,
                        json!({
                            "apiVersion": "v1", "kind": "Namespace",
                            "metadata": {"name": namespace}
                        }),
                    )
                    .await;
            }
            for crd_text in &chart.crds {
                for object in helm_apply_manifests(&[("crd".into(), crd_text.clone())]) {
                    if let Ok(def) = def_for_object(&client, &object).await {
                        let name = object
                            .pointer("/metadata/name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let exists = client.get(&def.gvr, None, &name).await.is_ok();
                        if crd_action(exists) == "create" {
                            client.create(&def.gvr, None, object).await?;
                        }
                        helm_wait_crd_established(&client, &def, &name).await?;
                    }
                }
            }
            // --atomic implies --wait; on apply failure or wait
            // timeout the release is rolled back (install: delete
            // what was created; upgrade: restore the previous
            // revision) instead of being left half-applied.
            let atomic = opts.has("--atomic");
            let mut created: Vec<Value> = Vec::new();
            let apply_and_wait = async {
                let mut apply_objects = helm_apply_manifests(&manifests);
                sort_apply_objects(&mut apply_objects);
                for mut object in apply_objects {
                    // test/delete/rollback hooks do not run on install/upgrade;
                    // `upgrade --install` on a new release is an install (#73)
                    let operation = if latest.is_none() { "install" } else { &sub };
                    if !hook_runs_for(&object, operation) {
                        continue;
                    }
                    if !hook_events(&object).is_empty() {
                        let timeout = parse_timeout_secs(opts.flag("--timeout").as_deref());
                        helm_run_one_hook(&client, object, &namespace, timeout).await?;
                        continue;
                    }
                    let def = def_for_object(&client, &object).await?;
                    if def.namespaced && object.pointer("/metadata/namespace").is_none() {
                        object["metadata"]["namespace"] = json!(namespace);
                    }
                    stamp_ownership(&mut object, &release_name, &namespace);
                    let name = object
                        .pointer("/metadata/name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let obj_ns = object_namespace(&object, def.namespaced, &namespace);
                    if hook_delete_policies(&object)
                        .iter()
                        .any(|p| p == "before-hook-creation")
                    {
                        let _ = client.delete(&def.gvr, obj_ns.as_deref(), &name).await;
                    }
                    match client.get(&def.gvr, obj_ns.as_deref(), &name).await {
                        Ok(existing_obj) => {
                            let mut updated = object.clone();
                            updated["metadata"]["resourceVersion"] = existing_obj
                                .pointer("/metadata/resourceVersion")
                                .cloned()
                                .unwrap_or(Value::Null);
                            client
                                .replace(&def.gvr, obj_ns.as_deref(), &name, updated)
                                .await?;
                        }
                        Err(_) => {
                            client
                                .create(&def.gvr, obj_ns.as_deref(), object.clone())
                                .await?;
                            // Hooks are not tracked as part of the
                            // release, so atomic rollback leaves
                            // them to their delete policy.
                            if hook_events(&object).is_empty() {
                                created.push(object.clone());
                            }
                        }
                    }
                }
                if wait_enabled(opts.has("--wait"), atomic) {
                    let timeout = parse_timeout_secs(opts.flag("--timeout").as_deref());
                    let deadline = std::time::Instant::now()
                        .checked_add(std::time::Duration::from_secs(timeout))
                        .unwrap_or_else(std::time::Instant::now);
                    loop {
                        let mut ready = true;
                        for object in helm_apply_manifests(&manifests) {
                            if object.get("kind").and_then(|v| v.as_str()) != Some("Deployment")
                                || !hook_events(&object).is_empty()
                            {
                                continue;
                            }
                            let name = object
                                .pointer("/metadata/name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            let def = def_for_object(&client, &object).await?;
                            let obj_ns = object_namespace(&object, def.namespaced, &namespace);
                            let live = client.get(&def.gvr, obj_ns.as_deref(), name).await?;
                            let want = live
                                .pointer("/spec/replicas")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(1);
                            let have = live
                                .pointer("/status/readyReplicas")
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0);
                            if have < want {
                                ready = false;
                            }
                        }
                        if ready {
                            break;
                        }
                        if std::time::Instant::now() > deadline {
                            bail!("Error: timed out waiting for the condition");
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    }
                }
                Ok::<(), anyhow::Error>(())
            };
            if let Err(error) = apply_and_wait.await {
                if atomic {
                    let previous = if sub == "upgrade" {
                        latest.as_ref()
                    } else {
                        None
                    };
                    if let Err(rollback_error) =
                        helm_atomic_rollback(&client, &created, previous, &release_name, &namespace)
                            .await
                    {
                        bail!("{error} (atomic rollback also failed: {rollback_error})");
                    }
                }
                return Err(error);
            }
            // prune resources removed since the previous revision
            if let Some(prev) = &latest {
                let old_manifest = prev.get("manifest").and_then(|v| v.as_str()).unwrap_or("");
                helm_prune(&client, old_manifest, &manifests, &namespace).await;
            }
            // mark previous superseded
            if let Some(mut prev) = latest.clone() {
                prev["info"]["status"] = json!("superseded");
                let _ = helm_store_release(&client, &prev).await;
            }
            let release = json!({
                "name": release_name,
                "namespace": namespace,
                "version": revision,
                "info": {
                    "status": "deployed",
                    "description": if revision > 1 { "Upgrade complete" } else { "Install complete" },
                    "first_deployed": chrono_now(),
                    "last_deployed": chrono_now(),
                },
                "chart": {
                    "values": chart.values,
                    "metadata": {
                        "name": chart.name,
                        "version": chart.version,
                        "appVersion": chart.app_version,
                        "description": chart.description,
                    }
                },
                "config": helm_user_values(opts).unwrap_or(json!({})),
                "manifest": manifest_text,
                "notes": notes,
                "hooks": hook_entries,
            });
            helm_store_release(&client, &release).await?;
            println!("NAME: {release_name}");
            println!("LAST DEPLOYED: {}", chrono_now());
            println!("NAMESPACE: {namespace}");
            println!("STATUS: deployed");
            println!("REVISION: {revision}");
            let notes = release.get("notes").and_then(|v| v.as_str()).unwrap_or("");
            if !notes.trim().is_empty() {
                println!("NOTES:\n{notes}");
            }
            Ok(())
        }
        "uninstall" => {
            let release_name = args.first().cloned().unwrap_or_default();
            let client = connect(opts).await?;
            let releases = helm_releases(&client, Some(&namespace)).await?;
            let Some(latest) = helm_latest(&releases, &release_name) else {
                if opts.ignore_not_found {
                    println!("release \"{release_name}\" uninstalled");
                    return Ok(());
                }
                bail!("Error: uninstall: Release not loaded: {release_name}: release: not found");
            };
            let manifest = latest
                .get("manifest")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let objects = helm_apply_manifests(&[("manifest".into(), manifest.to_string())]);
            if opts.dry_run.is_some() {
                println!("release \"{release_name}\" uninstalled (dry run)");
                return Ok(());
            }
            let release_namespace = latest
                .get("namespace")
                .and_then(|v| v.as_str())
                .unwrap_or(&namespace)
                .to_string();
            let hook_timeout = parse_timeout_secs(opts.flag("--timeout").as_deref());
            if !opts.has("--no-hooks") {
                helm_run_stored_hooks(
                    &client,
                    &latest,
                    "pre-delete",
                    &release_namespace,
                    hook_timeout,
                )
                .await?;
            }
            for object in objects.iter().rev() {
                if resource_policy_keep(object) {
                    continue;
                }
                if let Ok(def) = def_for_object(&client, object).await {
                    let name = object
                        .pointer("/metadata/name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let obj_ns = object_namespace(object, def.namespaced, &release_namespace);
                    let _ = client.delete(&def.gvr, obj_ns.as_deref(), name).await;
                }
            }
            if opts.has("--keep-history") {
                let mut kept = latest.clone();
                kept["info"]["status"] = json!("uninstalled");
                kept["info"]["description"] = json!("Uninstallation complete");
                helm_store_release(&client, &kept).await?;
            } else {
                let def = resolve_def(&client, "secrets").await?;
                for release in releases
                    .iter()
                    .filter(|r| r.get("name").and_then(|v| v.as_str()) == Some(&release_name))
                {
                    let version = release.get("version").and_then(|v| v.as_u64()).unwrap_or(1);
                    let _ = client
                        .delete(
                            &def.gvr,
                            Some(&release_namespace),
                            &format!("sh.helm.release.v1.{release_name}.v{version}"),
                        )
                        .await;
                }
            }
            if !opts.has("--no-hooks") {
                helm_run_stored_hooks(
                    &client,
                    &latest,
                    "post-delete",
                    &release_namespace,
                    hook_timeout,
                )
                .await?;
            }
            println!("release \"{release_name}\" uninstalled");
            Ok(())
        }
        "list" | "ls" => {
            let client = connect(opts).await?;
            let releases = helm_releases(
                &client,
                if opts.all_namespaces {
                    None
                } else {
                    Some(&namespace)
                },
            )
            .await?;
            let mut names: Vec<String> = releases
                .iter()
                .filter_map(|r| {
                    r.get("name")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                })
                .collect();
            names.sort();
            names.dedup();
            if opts.has("--short") || opts.rest.iter().any(|a| a == "-q") {
                for name in &names {
                    println!("{name}");
                }
                return Ok(());
            }
            let mut rows = Vec::new();
            for name in names {
                if let Some(release) = helm_latest(&releases, &name) {
                    rows.push(vec![
                        name,
                        release
                            .get("namespace")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                        release
                            .get("version")
                            .map(|v| v.to_string())
                            .unwrap_or_default(),
                        release
                            .pointer("/info/last_deployed")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                        release
                            .pointer("/info/status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                        format!(
                            "{}-{}",
                            release
                                .pointer("/chart/metadata/name")
                                .and_then(|v| v.as_str())
                                .unwrap_or(""),
                            release
                                .pointer("/chart/metadata/version")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                        ),
                        release
                            .pointer("/chart/metadata/appVersion")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                    ]);
                }
            }
            if matches!(opts.output.as_deref(), Some("json" | "yaml")) {
                let items: Vec<Value> = rows
                    .iter()
                    .map(|row| {
                        json!({
                            "name": row[0], "namespace": row[1],
                            "revision": row[2], "updated": row[3],
                            "status": row[4], "chart": row[5], "app_version": row[6],
                        })
                    })
                    .collect();
                if opts.output.as_deref() == Some("json") {
                    println!("{}", serde_json::to_string_pretty(&items)?);
                } else {
                    print!("{}", crate::yaml::to_string(&Value::Array(items))?);
                }
                return Ok(());
            }
            print_table(
                &[
                    "NAME".into(),
                    "NAMESPACE".into(),
                    "REVISION".into(),
                    "UPDATED".into(),
                    "STATUS".into(),
                    "CHART".into(),
                    "APP VERSION".into(),
                ],
                &rows,
                false,
            );
            Ok(())
        }
        "history" => {
            let release_name = args.first().cloned().unwrap_or_default();
            let client = connect(opts).await?;
            let releases = helm_releases(&client, Some(&namespace)).await?;
            let rows: Vec<Vec<String>> = releases
                .iter()
                .filter(|r| r.get("name").and_then(|v| v.as_str()) == Some(&release_name))
                .map(|r| {
                    vec![
                        r.get("version").map(|v| v.to_string()).unwrap_or_default(),
                        r.pointer("/info/last_deployed")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                        r.pointer("/info/status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                        format!(
                            "{}-{}",
                            r.pointer("/chart/metadata/name")
                                .and_then(|v| v.as_str())
                                .unwrap_or(""),
                            r.pointer("/chart/metadata/version")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                        ),
                        r.pointer("/chart/metadata/appVersion")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                        r.pointer("/info/description")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                    ]
                })
                .collect();
            print_table(
                &[
                    "REVISION".into(),
                    "UPDATED".into(),
                    "STATUS".into(),
                    "CHART".into(),
                    "APP VERSION".into(),
                    "DESCRIPTION".into(),
                ],
                &rows,
                false,
            );
            Ok(())
        }
        "status" => {
            let release_name = args.first().cloned().unwrap_or_default();
            let client = connect(opts).await?;
            let releases = helm_releases(&client, Some(&namespace)).await?;
            let Some(release) = helm_latest(&releases, &release_name) else {
                bail!("Error: release: not found");
            };
            println!("NAME: {release_name}");
            println!(
                "LAST DEPLOYED: {}",
                release
                    .pointer("/info/last_deployed")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            );
            println!("NAMESPACE: {namespace}");
            println!(
                "STATUS: {}",
                release
                    .pointer("/info/status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            );
            println!(
                "REVISION: {}",
                release
                    .get("version")
                    .map(|v| v.to_string())
                    .unwrap_or_default()
            );
            Ok(())
        }
        "get" => {
            let what = args.first().cloned().unwrap_or_default();
            let release_name = args.get(1).cloned().unwrap_or_default();
            let client = connect(opts).await?;
            let releases = helm_releases(&client, Some(&namespace)).await?;
            let Some(release) = helm_latest(&releases, &release_name) else {
                bail!("Error: release: not found");
            };
            match what.as_str() {
                "manifest" => print!(
                    "{}",
                    release
                        .get("manifest")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                ),
                "values" => {
                    let config = release.get("config").cloned().unwrap_or(json!({}));
                    let shown = if opts.has("--all") {
                        let defaults = release
                            .pointer("/chart/values")
                            .cloned()
                            .unwrap_or(json!({}));
                        crate::helm::merge_values(&defaults, &config)
                    } else {
                        config
                    };
                    print!("{}", crate::yaml::to_string(&shown)?);
                }
                "notes" => print!(
                    "{}",
                    release.get("notes").and_then(|v| v.as_str()).unwrap_or("")
                ),
                "hooks" => {
                    if let Some(hooks) = release.get("hooks").and_then(|v| v.as_array()) {
                        for hook in hooks {
                            println!(
                                "---\n# Source: {}",
                                hook.get("path").and_then(|v| v.as_str()).unwrap_or("")
                            );
                            print!(
                                "{}",
                                hook.get("manifest").and_then(|v| v.as_str()).unwrap_or("")
                            );
                        }
                    }
                }
                "metadata" => {
                    let metadata = json!({
                        "name": release.get("name"),
                        "namespace": release.get("namespace"),
                        "version": release.get("version"),
                        "status": release.pointer("/info/status"),
                        "chart": release.pointer("/chart/metadata/name"),
                        "chartVersion": release.pointer("/chart/metadata/version"),
                        "appVersion": release.pointer("/chart/metadata/appVersion"),
                    });
                    print!("{}", crate::yaml::to_string(&metadata)?);
                }
                "all" => {
                    print!("{}", crate::yaml::to_string(&release)?);
                }
                _ => bail!("error: helm get manifest|values|notes|hooks|metadata|all RELEASE"),
            }
            Ok(())
        }
        "rollback" => {
            let release_name = args.first().cloned().unwrap_or_default();
            let target: u64 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
            let client = connect(opts).await?;
            let releases = helm_releases(&client, Some(&namespace)).await?;
            let Some(latest) = helm_latest(&releases, &release_name) else {
                bail!("Error: release: not found");
            };
            let revision = latest.get("version").and_then(|v| v.as_u64()).unwrap_or(1);
            let target = if target == 0 {
                revision.saturating_sub(1)
            } else {
                target
            };
            let Some(mut rolled) = releases
                .iter()
                .find(|r| {
                    r.get("name").and_then(|v| v.as_str()) == Some(&release_name)
                        && r.get("version").and_then(|v| v.as_u64()) == Some(target)
                })
                .cloned()
            else {
                bail!("Error: release: not found");
            };
            // pre/post-rollback hooks from the target revision (#82).
            let hook_timeout = parse_timeout_secs(opts.flag("--timeout").as_deref());
            if !opts.has("--no-hooks") {
                helm_run_stored_hooks(&client, &rolled, "pre-rollback", &namespace, hook_timeout)
                    .await?;
            }
            let manifest = rolled
                .get("manifest")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            for mut object in helm_apply_manifests(&[("manifest".into(), manifest.clone())]) {
                let def = def_for_object(&client, &object).await?;
                if def.namespaced && object.pointer("/metadata/namespace").is_none() {
                    object["metadata"]["namespace"] = json!(namespace);
                }
                stamp_ownership(&mut object, &release_name, &namespace);
                let name = object
                    .pointer("/metadata/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let obj_ns = object_namespace(&object, def.namespaced, &namespace);
                match client.get(&def.gvr, obj_ns.as_deref(), &name).await {
                    Ok(existing_obj) => {
                        object["metadata"]["resourceVersion"] = existing_obj
                            .pointer("/metadata/resourceVersion")
                            .cloned()
                            .unwrap_or(Value::Null);
                        client
                            .replace(&def.gvr, obj_ns.as_deref(), &name, object.clone())
                            .await?;
                    }
                    Err(_) => {
                        client
                            .create(&def.gvr, obj_ns.as_deref(), object.clone())
                            .await?;
                    }
                }
            }
            let current_manifest = latest
                .get("manifest")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            helm_prune(
                &client,
                &current_manifest,
                &[("manifest".into(), manifest.clone())],
                &namespace,
            )
            .await;
            let mut prev = latest.clone();
            prev["info"]["status"] = json!("superseded");
            let _ = helm_store_release(&client, &prev).await;
            rolled["version"] = json!(revision + 1);
            rolled["info"]["status"] = json!("deployed");
            rolled["info"]["description"] = json!(format!("Rollback to {target}"));
            rolled["info"]["last_deployed"] = json!(chrono_now());
            helm_store_release(&client, &rolled).await?;
            if !opts.has("--no-hooks") {
                helm_run_stored_hooks(&client, &rolled, "post-rollback", &namespace, hook_timeout)
                    .await?;
            }
            println!("Rollback was a success! Happy Helming!");
            Ok(())
        }
        "repo" => cmd_helm_repo(opts).await,
        "search" => cmd_helm_search(opts).await,
        "package" => {
            let chart_path = args.first().cloned().unwrap_or_default();
            let chart = helm_load_chart_ref(&chart_path, opts).await?;
            if !valid_name(&chart.name)
                || chart.version.contains('/')
                || chart.version.contains("..")
            {
                bail!("error: invalid chart name or version");
            }
            let filename = format!("{}-{}.tgz", chart.name, chart.version);
            let out = match opts.flag("-d").or_else(|| opts.flag("--destination")) {
                Some(dir) => {
                    std::fs::create_dir_all(&dir)?;
                    format!("{}/{filename}", dir.trim_end_matches('/'))
                }
                None => filename,
            };
            let file = std::fs::File::create(&out)?;
            let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            tar.append_dir_all(&chart.name, &chart_path)?;
            tar.finish()?;
            println!("Successfully packaged chart and saved it to: {out}");
            Ok(())
        }
        "env" => {
            println!("HELM_BIN=\"helm\"");
            println!(
                "HELM_CACHE_HOME=\"{}\"",
                helm_cache_dir()
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            );
            println!("HELM_CONFIG_HOME=\"{}\"", helm_config_dir().display());
            println!("HELM_DATA_HOME=\"{}\"", helm_data_dir().display());
            println!("HELM_DEBUG=\"false\"");
            println!("HELM_NAMESPACE=\"{namespace}\"");
            Ok(())
        }
        "help" => {
            println!(
                "helm-oxide: Rust port of Helm (compatible subset)\n\nCommands:\n  template, lint, show, install, upgrade, uninstall, list, history,\n  status, get, rollback, repo, search, package, version, env,\n  create, pull, dependency, test, completion, help"
            );
            Ok(())
        }
        "completion" => {
            let shell = args.first().map(|s| s.as_str()).unwrap_or("bash");
            println!("# helm-oxide completion for {shell}");
            println!(
                "# commands: template lint show install upgrade uninstall list history status get rollback repo search package version env create pull dependency test"
            );
            Ok(())
        }
        "create" => {
            let name = args.first().cloned().unwrap_or_default();
            if !valid_name(&name) {
                bail!("error: helm create NAME");
            }
            let dir = std::path::Path::new(&name);
            std::fs::create_dir_all(dir.join("templates/tests"))?;
            std::fs::create_dir_all(dir.join("charts"))?;
            std::fs::write(
                dir.join("Chart.yaml"),
                format!(
                    "apiVersion: v2\nname: {name}\ndescription: A Helm chart for Kubernetes\ntype: application\nversion: 0.1.0\nappVersion: \"1.16.0\"\n"
                ),
            )?;
            std::fs::write(dir.join("values.yaml"), "replicaCount: 1\n")?;
            std::fs::write(
                dir.join("templates/configmap.yaml"),
                "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ .Release.Name }}-config\ndata:\n  replicaCount: {{ .Values.replicaCount | quote }}\n",
            )?;
            std::fs::write(
                dir.join("templates/NOTES.txt"),
                "Thank you for installing {{ .Chart.Name }}.\n",
            )?;
            std::fs::write(dir.join(".helmignore"), ".DS_Store\n.git/\n*.swp\n")?;
            println!("Creating {name}");
            Ok(())
        }
        "pull" => {
            let chart_ref = args.first().cloned().unwrap_or_default();
            let chart = helm_load_chart_ref(&chart_ref, opts).await?;
            let dest = opts
                .flag("-d")
                .or_else(|| opts.flag("--destination"))
                .unwrap_or_else(|| ".".into());
            std::fs::create_dir_all(&dest)?;
            if opts.has("--untar") {
                let out = std::path::Path::new(&dest).join(&chart.name);
                std::fs::create_dir_all(out.join("templates"))?;
                std::fs::write(out.join("Chart.yaml"), &chart.chart_yaml)?;
                std::fs::write(
                    out.join("values.yaml"),
                    crate::yaml::to_string(&chart.values).unwrap_or_default(),
                )?;
                for (path, content) in &chart.templates {
                    let target = out.join(path);
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(target, content)?;
                }
                println!("Untarred chart to {dest}");
            } else {
                let filename = format!("{}-{}.tgz", chart.name, chart.version);
                let out = format!("{}/{filename}", dest.trim_end_matches('/'));
                let file = std::fs::File::create(&out)?;
                let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
                let mut tar = tar::Builder::new(gz);
                tar.append_dir_all(&chart.name, &chart.dir)?;
                tar.finish()?;
                println!("Downloaded chart to {out}");
            }
            Ok(())
        }
        "dependency" | "dependencies" => {
            let action = args.first().map(|s| s.as_str()).unwrap_or("list");
            let chart_path = args.get(1).cloned().unwrap_or_else(|| ".".into());
            let chart = helm_load_chart_ref(&chart_path, opts).await?;
            let chart_yaml: Value = crate::yaml::from_str(&chart.chart_yaml).unwrap_or(json!({}));
            let deps = chart_yaml
                .get("dependencies")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            match action {
                "list" => {
                    let rows: Vec<Vec<String>> = deps
                        .iter()
                        .map(|dep| {
                            let name = dep.get("name").and_then(|v| v.as_str()).unwrap_or("");
                            let present = chart.dir.join("charts").join(name).exists();
                            vec![
                                name.into(),
                                dep.get("version")
                                    .map(crate::helm::value_to_string)
                                    .unwrap_or_default(),
                                dep.get("repository")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .into(),
                                if present {
                                    "ok".into()
                                } else {
                                    "missing".into()
                                },
                            ]
                        })
                        .collect();
                    print_table(
                        &[
                            "NAME".into(),
                            "VERSION".into(),
                            "REPOSITORY".into(),
                            "STATUS".into(),
                        ],
                        &rows,
                        false,
                    );
                    Ok(())
                }
                "update" | "build" => {
                    let mut missing = Vec::new();
                    for dep in &deps {
                        let name = dep.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        if !chart.dir.join("charts").join(name).exists() {
                            missing.push(name.to_string());
                        }
                    }
                    if missing.is_empty() {
                        println!("Saving 0 charts\nDeleting outdated charts");
                        Ok(())
                    } else {
                        bail!(
                            "Error: dependencies missing in charts/: {} (remote dependency fetching not supported)",
                            missing.join(", ")
                        )
                    }
                }
                other => bail!("Error: unknown command \"{other}\" for \"helm dependency\""),
            }
        }
        "test" => {
            let release_name = args.first().cloned().unwrap_or_default();
            let client = connect(opts).await?;
            let releases = helm_releases(&client, Some(&namespace)).await?;
            let Some(release) = helm_latest(&releases, &release_name) else {
                bail!("Error: release: not found");
            };
            let hooks = release
                .get("hooks")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let tests: Vec<&Value> = hooks
                .iter()
                .filter(|hook| {
                    hook.get("events")
                        .and_then(|v| v.as_array())
                        .map(|events| events.iter().any(|e| e.as_str() == Some("test")))
                        .unwrap_or(false)
                })
                .collect();
            if tests.is_empty() {
                println!("No tests found for release {release_name}");
                return Ok(());
            }
            for hook in tests {
                let manifest = hook.get("manifest").and_then(|v| v.as_str()).unwrap_or("");
                for mut object in helm_apply_manifests(&[("test".into(), manifest.to_string())]) {
                    let def = def_for_object(&client, &object).await?;
                    if def.namespaced && object.pointer("/metadata/namespace").is_none() {
                        object["metadata"]["namespace"] = json!(namespace);
                    }
                    let name = object
                        .pointer("/metadata/name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let obj_ns = object
                        .pointer("/metadata/namespace")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let _ = client.delete(&def.gvr, obj_ns.as_deref(), &name).await;
                    client.create(&def.gvr, obj_ns.as_deref(), object).await?;
                    println!("NAME: {name}\nSTATUS: created");
                }
            }
            Ok(())
        }
        "registry" | "plugin" | "verify" => {
            bail!("Error: helm {sub} is not supported yet")
        }
        "version" => {
            println!(
                "version.BuildInfo{{Version:\"v{}\", GitCommit:\"\", GoVersion:\"rust\"}}",
                env!("CARGO_PKG_VERSION")
            );
            Ok(())
        }
        _ => bail!(
            "error: helm subcommands: template, lint, show, install, upgrade, uninstall, list, history, status, get, rollback, repo, search, package, version, env, create, pull, dependency, test, completion, help"
        ),
    }
}

pub(crate) fn helm_config_dir() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("HELM_CONFIG_HOME") {
        return std::path::PathBuf::from(dir);
    }
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config")
        });
    base.join("helm")
}

pub(crate) fn helm_cache_dir() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("HELM_CACHE_HOME") {
        return std::path::PathBuf::from(dir).join("repository");
    }
    let base = std::env::var("XDG_CACHE_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".cache")
        });
    base.join("helm/repository")
}

pub(crate) fn helm_data_dir() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("HELM_DATA_HOME") {
        return std::path::PathBuf::from(dir);
    }
    let base = std::env::var("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/share")
        });
    base.join("helm")
}

pub(crate) async fn cmd_helm_repo(opts: &GlobalOpts) -> Result<()> {
    let sub = opts.rest.get(1).cloned().unwrap_or_default();
    let args: Vec<String> = positionals(&opts.rest[2.min(opts.rest.len())..]);
    let dir = helm_config_dir();
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("repositories.yaml");
    let mut repos: Value = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| crate::yaml::from_str(&t).ok())
        .unwrap_or(json!({"apiVersion": "", "generated": "", "repositories": []}));
    match sub.as_str() {
        "add" => {
            if args.len() < 2 {
                bail!("error: helm repo add NAME URL");
            }
            let (name, url) = (args[0].clone(), args[1].clone());
            if !valid_name(&name) {
                bail!("error: invalid repository name");
            }
            let existing_url = repos["repositories"]
                .as_array()
                .and_then(|list| {
                    list.iter()
                        .find(|r| r.get("name").and_then(|v| v.as_str()) == Some(&name))
                })
                .and_then(|r| r.get("url").and_then(|v| v.as_str()).map(|s| s.to_string()));
            if let Some(existing) = existing_url {
                if existing != url && !opts.has("--force-update") {
                    bail!(
                        "Error: repository name ({name}) already exists, please specify a different name"
                    );
                }
                if existing == url {
                    println!("\"{name}\" already exists with the same configuration, skipping");
                    return Ok(());
                }
            }
            let index = fetch_text(&format!("{}/index.yaml", url.trim_end_matches('/'))).await?;
            let _: Value = crate::yaml::from_str(&index).map_err(|_| {
                anyhow::anyhow!("Error: looks like \"{url}\" is not a valid chart repository")
            })?;
            let cache = helm_cache_dir();
            std::fs::create_dir_all(&cache)?;
            std::fs::write(cache.join(format!("{name}-index.yaml")), &index)?;
            // repositories: null / {} in an existing file must not
            // panic; start from an empty list (#66).
            if !repos["repositories"].is_array() {
                repos["repositories"] = json!([]);
            }
            let list = repos["repositories"]
                .as_array_mut()
                .expect("just ensured array");
            list.retain(|r| r.get("name").and_then(|v| v.as_str()) != Some(&name));
            list.push(json!({"name": name, "url": url}));
            std::fs::write(&file, crate::yaml::to_string(&repos)?)?;
            println!("\"{name}\" has been added to your repositories");
            Ok(())
        }
        "list" => {
            let rows: Vec<Vec<String>> = repos["repositories"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .map(|r| {
                            vec![
                                r.get("name").and_then(|v| v.as_str()).unwrap_or("").into(),
                                r.get("url").and_then(|v| v.as_str()).unwrap_or("").into(),
                            ]
                        })
                        .collect()
                })
                .unwrap_or_default();
            if rows.is_empty() {
                bail!("Error: no repositories to show");
            }
            if matches!(opts.output.as_deref(), Some("json" | "yaml")) {
                let items: Vec<Value> = rows
                    .iter()
                    .map(|row| json!({"name": row[0], "url": row[1]}))
                    .collect();
                if opts.output.as_deref() == Some("json") {
                    println!("{}", serde_json::to_string_pretty(&items)?);
                } else {
                    print!("{}", crate::yaml::to_string(&Value::Array(items))?);
                }
                return Ok(());
            }
            print_table(&["NAME".into(), "URL".into()], &rows, false);
            Ok(())
        }
        "update" => {
            let cache = helm_cache_dir();
            std::fs::create_dir_all(&cache)?;
            println!("Hang tight while we grab the latest from your chart repositories...");
            if let Some(list) = repos["repositories"].as_array() {
                for repo in list {
                    let name = repo.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    let url = repo.get("url").and_then(|v| v.as_str()).unwrap_or("");
                    match fetch_text(&format!("{}/index.yaml", url.trim_end_matches('/'))).await {
                        Ok(index) => {
                            std::fs::write(cache.join(format!("{name}-index.yaml")), index)?;
                            println!(
                                "...Successfully got an update from the \"{name}\" chart repository"
                            );
                        }
                        Err(e) => println!(
                            "...Unable to get an update from the \"{name}\" chart repository:\n\t{e}"
                        ),
                    }
                }
            }
            println!("Update Complete. ⎈Happy Helming!⎈");
            Ok(())
        }
        "remove" => {
            let name = args.first().cloned().unwrap_or_default();
            let exists = repos["repositories"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .any(|r| r.get("name").and_then(|v| v.as_str()) == Some(&name))
                })
                .unwrap_or(false);
            if !exists {
                bail!("Error: no repo named \"{name}\" found");
            }
            if let Some(list) = repos["repositories"].as_array_mut() {
                list.retain(|r| r.get("name").and_then(|v| v.as_str()) != Some(&name));
            }
            std::fs::write(&file, crate::yaml::to_string(&repos)?)?;
            println!("\"{name}\" has been removed from your repositories");
            Ok(())
        }
        _ => bail!("error: helm repo add|list|update|remove"),
    }
}

pub(crate) async fn fetch_text(url: &str) -> Result<String> {
    // An https repo must not redirect-downgrade to http (#65); an
    // explicitly http repo stays http-capable.
    let proto = if url.starts_with("https://") {
        "=https"
    } else {
        "=https,http"
    };
    let output = tokio::process::Command::new("curl")
        .args([
            "-fsSL",
            "--proto",
            proto,
            "--proto-redir",
            proto,
            "--max-time",
            "30",
            "--",
            url,
        ])
        .env_remove("KUBE_OXIDE_TOKEN")
        .output()
        .await?;
    if !output.status.success() {
        bail!(
            "error: fetching {url}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

pub(crate) async fn cmd_helm_search(opts: &GlobalOpts) -> Result<()> {
    if opts.rest.get(1).map(|s| s.as_str()) == Some("hub") {
        bail!("Error: search hub is not supported (Artifact Hub); use search repo");
    }
    let keyword = positionals(&opts.rest[2.min(opts.rest.len())..])
        .first()
        .cloned()
        .unwrap_or_default()
        .to_lowercase();
    let cache = helm_cache_dir();
    let mut rows = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&cache) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(repo) = name.strip_suffix("-index.yaml") else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let Ok(index) = crate::yaml::from_str::<Value>(&text) else {
                continue;
            };
            if let Some(entries) = index.get("entries").and_then(|v| v.as_object()) {
                for (chart, versions) in entries {
                    if !keyword.is_empty() && !chart.to_lowercase().contains(&keyword) {
                        continue;
                    }
                    if let Some(latest) = versions.as_array().and_then(|v| v.first()) {
                        rows.push(vec![
                            format!("{repo}/{chart}"),
                            latest
                                .get("version")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .into(),
                            latest
                                .get("appVersion")
                                .map(crate::helm::value_to_string)
                                .unwrap_or_default(),
                            latest
                                .get("description")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .into(),
                        ]);
                    }
                }
            }
        }
    }
    rows.sort();
    if matches!(opts.output.as_deref(), Some("json" | "yaml")) {
        let items: Vec<Value> = rows
            .iter()
            .map(|row| {
                json!({
                    "name": row[0], "chart_version": row[1],
                    "app_version": row[2], "description": row[3],
                })
            })
            .collect();
        if opts.output.as_deref() == Some("json") {
            println!("{}", serde_json::to_string_pretty(&items)?);
        } else {
            print!("{}", crate::yaml::to_string(&Value::Array(items))?);
        }
        return Ok(());
    }
    if rows.is_empty() {
        println!("No results found");
        return Ok(());
    }
    print_table(
        &[
            "NAME".into(),
            "CHART VERSION".into(),
            "APP VERSION".into(),
            "DESCRIPTION".into(),
        ],
        &rows,
        false,
    );
    Ok(())
}

#[cfg(test)]
mod hook_tests {
    use super::*;

    fn obj(name: &str, annotations: Value) -> Value {
        json!({"kind": "Job", "metadata": {"name": name, "annotations": annotations}})
    }

    #[test]
    fn hook_lifecycle_filtering() {
        let pre = obj("a", json!({"helm.sh/hook": "pre-install,pre-upgrade"}));
        assert!(hook_runs_for(&pre, "install"));
        assert!(hook_runs_for(&pre, "upgrade"));
        assert!(!hook_runs_for(&pre, "uninstall"));
        let del = obj("b", json!({"helm.sh/hook": "pre-delete"}));
        assert!(hook_runs_for(&del, "uninstall"));
        assert!(!hook_runs_for(&del, "install"));
        let test = obj("c", json!({"helm.sh/hook": "test"}));
        assert!(hook_runs_for(&test, "test"));
        assert!(!hook_runs_for(&test, "upgrade"));
        let plain = obj("d", json!({}));
        assert!(hook_runs_for(&plain, "install"));
        assert!(!hook_runs_for(&plain, "uninstall"));
        let rollback = obj("e", json!({"helm.sh/hook": "post-rollback"}));
        assert!(hook_runs_for(&rollback, "rollback"));
        assert!(!hook_runs_for(&rollback, "upgrade"));
    }

    #[test]
    fn hook_order_phase_then_weight_then_name() {
        let mut objects = vec![
            obj("post", json!({"helm.sh/hook": "post-install"})),
            obj("regular", json!({})),
            obj(
                "pre-late",
                json!({"helm.sh/hook": "pre-install", "helm.sh/hook-weight": "5"}),
            ),
            obj(
                "pre-early",
                json!({"helm.sh/hook": "pre-install", "helm.sh/hook-weight": "-5"}),
            ),
            obj("pre-mid", json!({"helm.sh/hook": "pre-install"})),
        ];
        sort_apply_objects(&mut objects);
        let names: Vec<&str> = objects
            .iter()
            .map(|o| {
                o.pointer("/metadata/name")
                    .and_then(|v| v.as_str())
                    .unwrap()
            })
            .collect();
        assert_eq!(
            names,
            vec!["pre-early", "pre-mid", "pre-late", "regular", "post"]
        );
    }

    #[test]
    fn hook_delete_policy_and_resource_keep() {
        let o = obj(
            "a",
            json!({
                "helm.sh/hook": "pre-install",
                "helm.sh/hook-delete-policy": "before-hook-creation,hook-succeeded",
                "helm.sh/resource-policy": "keep"
            }),
        );
        assert_eq!(
            hook_delete_policies(&o),
            vec!["before-hook-creation", "hook-succeeded"]
        );
        assert!(resource_policy_keep(&o));
        assert!(!resource_policy_keep(&obj("b", json!({}))));
        assert_eq!(
            hook_weight(&obj("c", json!({"helm.sh/hook-weight": "bogus"}))),
            0
        );
    }

    #[test]
    fn crd_install_only() {
        assert_eq!(crd_action(false), "create");
        assert_eq!(crd_action(true), "skip-existing");
    }

    #[test]
    fn ownership_stamp_regular_not_hook() {
        let mut regular = json!({
            "apiVersion": "v1", "kind": "ConfigMap",
            "metadata": {"name": "cm", "labels": {"app": "x"},
                         "annotations": {"note": "y"}}
        });
        stamp_ownership(&mut regular, "rel", "team-a");
        assert_eq!(
            regular.pointer("/metadata/labels/app.kubernetes.io~1managed-by"),
            Some(&json!("Helm"))
        );
        assert_eq!(
            regular.pointer("/metadata/labels/app"),
            Some(&json!("x")),
            "existing labels preserved"
        );
        assert_eq!(
            regular.pointer("/metadata/annotations/meta.helm.sh~1release-name"),
            Some(&json!("rel"))
        );
        assert_eq!(
            regular.pointer("/metadata/annotations/meta.helm.sh~1release-namespace"),
            Some(&json!("team-a"))
        );
        assert_eq!(
            regular.pointer("/metadata/annotations/note"),
            Some(&json!("y")),
            "existing annotations preserved"
        );
        // No metadata/labels/annotations at all yet.
        let mut bare = json!({"kind": "Secret", "metadata": {"name": "s"}});
        stamp_ownership(&mut bare, "rel", "team-a");
        assert_eq!(
            bare.pointer("/metadata/annotations/meta.helm.sh~1release-name"),
            Some(&json!("rel"))
        );
        // Hooks are not stamped, matching upstream Helm.
        let mut hook = obj("job", json!({"helm.sh/hook": "pre-install"}));
        stamp_ownership(&mut hook, "rel", "team-a");
        assert!(hook.pointer("/metadata/labels").is_none());
        assert!(
            hook.pointer("/metadata/annotations/meta.helm.sh~1release-name")
                .is_none()
        );
    }

    #[test]
    fn object_namespace_falls_back_to_release() {
        let no_ns = json!({"kind": "ConfigMap", "metadata": {"name": "cm"}});
        assert_eq!(
            object_namespace(&no_ns, true, "team-a"),
            Some("team-a".into())
        );
        let own_ns = json!({"kind": "ConfigMap",
                            "metadata": {"name": "cm", "namespace": "other"}});
        assert_eq!(
            object_namespace(&own_ns, true, "team-a"),
            Some("other".into())
        );
        let cluster = json!({"kind": "ClusterRole", "metadata": {"name": "cr"}});
        assert_eq!(object_namespace(&cluster, false, "team-a"), None);
    }

    #[test]
    fn atomic_implies_wait_and_timeout_parsing() {
        assert!(wait_enabled(false, true));
        assert!(wait_enabled(true, false));
        assert!(!wait_enabled(false, false));
        assert_eq!(parse_timeout_secs(None), 300);
        assert_eq!(parse_timeout_secs(Some("45")), 45);
        assert_eq!(parse_timeout_secs(Some("45s")), 45);
        assert_eq!(parse_timeout_secs(Some("5m")), 300);
        assert_eq!(parse_timeout_secs(Some("1h")), 3600);
        assert_eq!(parse_timeout_secs(Some("bogus")), 300);
        // #79: saturating values are capped, never overflow Instant.
        assert_eq!(
            parse_timeout_secs(Some("999999999999999999h")),
            crate::client::MAX_DURATION_SECS as u64
        );
    }

    #[test]
    fn rollback_deletions_install_vs_upgrade() {
        let cm = |name: &str| {
            json!({"apiVersion": "v1", "kind": "ConfigMap",
                   "metadata": {"name": name}})
        };
        let created = vec![cm("a"), cm("b")];
        // Install: everything created is deleted, newest first.
        let names: Vec<String> = rollback_deletions(&created, None, "team-a")
            .iter()
            .map(|o| {
                o.pointer("/metadata/name")
                    .and_then(|v| v.as_str())
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(names, vec!["b", "a"]);
        // Upgrade: objects that were in the previous revision are
        // restored by re-applying it, not deleted — even when the
        // previous manifest carries an explicit namespace and the
        // created object relied on the release-namespace fallback.
        let previous = vec![json!({"apiVersion": "v1", "kind": "ConfigMap",
                                   "metadata": {"name": "a", "namespace": "team-a"}})];
        let deletions = rollback_deletions(&created, Some(&previous), "team-a");
        assert_eq!(deletions.len(), 1);
        assert_eq!(deletions[0].pointer("/metadata/name"), Some(&json!("b")));
        // resource-policy: keep survives either way.
        let kept = vec![json!({"apiVersion": "v1", "kind": "ConfigMap",
                               "metadata": {"name": "keep",
                                            "annotations": {"helm.sh/resource-policy": "keep"}}})];
        assert!(rollback_deletions(&kept, None, "team-a").is_empty());
    }
}
