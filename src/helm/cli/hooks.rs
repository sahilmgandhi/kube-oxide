// SPDX-License-Identifier: Apache-2.0
//! Hook/ownership/manifest helpers (split from helm_cmd.rs, #87).

use super::*;

/// `# Source: <chart>/<path>` comment for a rendered manifest.
/// Chart names and template file names are chart-controlled; a
/// newline in either would inject extra YAML documents into the
/// stored release manifest (later applied/deleted on rollback
/// and uninstall), so control characters are flattened.
pub(crate) fn clean_control(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

pub(crate) fn source_comment(chart_name: &str, path: &str) -> String {
    format!(
        "# Source: {}/{}",
        clean_control(chart_name),
        clean_control(path)
    )
}

/// One metadata annotation off a manifest object, typed (#85).
/// The object itself stays `Value`: it is applied to the API
/// as-is, and CRD manifests are schemaless.
pub(crate) fn object_annotation<'a>(object: &'a Value, key: &str) -> Option<&'a str> {
    crate::types::KubeObject::parse(object)
        .metadata
        .annotation(key)
}

/// Stamp `metadata.namespace` when a namespaced manifest object
/// does not carry one (the common rendered-manifest case).
pub(crate) fn ensure_object_namespace(object: &mut Value, namespaced: bool, namespace: &str) {
    if namespaced
        && crate::types::KubeObject::parse(object)
            .metadata
            .namespace
            .is_none()
    {
        object["metadata"]["namespace"] = json!(namespace);
    }
}

/// Copy the live object's resourceVersion onto an update, so
/// replace does not conflict.
pub(crate) fn stamp_resource_version(object: &mut Value, existing: &Value) {
    object["metadata"]["resourceVersion"] = match crate::types::KubeObject::parse(existing)
        .metadata
        .resource_version
    {
        Some(rv) => json!(rv),
        None => Value::Null,
    };
}

pub(crate) fn object_kind(object: &Value) -> &str {
    crate::types::KubeObject::parse(object).kind.unwrap_or("")
}

/// Helm hook annotations on one rendered object.
pub(crate) fn hook_events(object: &Value) -> Vec<String> {
    object_annotation(object, "helm.sh/hook")
        .unwrap_or("")
        .split(',')
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .collect()
}

pub(crate) fn hook_weight(object: &Value) -> i64 {
    object_annotation(object, "helm.sh/hook-weight")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// helm.sh/hook-delete-policy values (before-hook-creation,
/// hook-succeeded, hook-failed); empty means Helm's default.
pub(crate) fn hook_delete_policies(object: &Value) -> Vec<String> {
    object_annotation(object, "helm.sh/hook-delete-policy")
        .unwrap_or("")
        .split(',')
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .collect()
}

/// `helm.sh/resource-policy: keep` objects survive uninstall/prune.
pub(crate) fn resource_policy_keep(object: &Value) -> bool {
    object_annotation(object, "helm.sh/resource-policy") == Some("keep")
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
        crate::types::KubeObject::parse(object)
            .metadata
            .namespace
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
    let object = crate::types::KubeObject::parse(object);
    format!(
        "{}/{}/{}/{}",
        object.api_version.unwrap_or(""),
        object.kind.unwrap_or(""),
        object.metadata.namespace.unwrap_or(release_namespace),
        object.metadata.name.unwrap_or("")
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
            .then_with(|| obj_name(a).cmp(obj_name(b)))
    });
    // Non-hook objects sort by InstallOrder kind rank then name (#147).
    objects.sort_by(|a, b| {
        let ha = hook_events(a).is_empty();
        let hb = hook_events(b).is_empty();
        if ha && hb {
            install_order_rank(&obj_kind(a))
                .cmp(&install_order_rank(&obj_kind(b)))
                .then_with(|| obj_name(a).cmp(obj_name(b)))
        } else {
            std::cmp::Ordering::Equal
        }
    });
}

fn obj_kind(object: &Value) -> String {
    object
        .get("kind")
        .and_then(|k| k.as_str())
        .unwrap_or("")
        .to_string()
}

/// InstallOrder rank per upstream kind_sorter.go (#147).
fn install_order_rank(kind: &str) -> usize {
    const ORDER: &[&str] = &[
        "Namespace",
        "ServiceAccount",
        "Secret",
        "ConfigMap",
        "CustomResourceDefinition",
        "ClusterRole",
        "Role",
        "ClusterRoleBinding",
        "RoleBinding",
        "Service",
        "Deployment",
        "Ingress",
        "ValidatingWebhookConfiguration",
    ];
    ORDER
        .iter()
        .position(|k| k.eq_ignore_ascii_case(kind))
        .unwrap_or(usize::MAX)
}

/// UninstallOrder rank per upstream kind_sorter.go (#147).
#[allow(dead_code)]
fn uninstall_order_rank(kind: &str) -> usize {
    const ORDER: &[&str] = &[
        "ValidatingWebhookConfiguration",
        "Ingress",
        "Service",
        "Deployment",
        "ClusterRoleBinding",
        "RoleBinding",
        "ClusterRole",
        "Role",
        "CustomResourceDefinition",
        "ConfigMap",
        "Secret",
        "ServiceAccount",
        "Namespace",
    ];
    ORDER
        .iter()
        .position(|k| k.eq_ignore_ascii_case(kind))
        .unwrap_or(usize::MAX)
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
        // A separator glued to the next document
        // (`---apiVersion: v1`, from `---\n{{- /* c */ -}}\n`
        // trim markers eating both newlines, or `---# comment`)
        // is still a separator: upstream Helm re-emits each
        // manifest, so the glued form never reaches kubectl.
        let glued = trimmed.strip_prefix("---").filter(|rest| {
            rest.chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || "#{['\"".contains(c))
        });
        if trimmed == "---" || trimmed.starts_with("--- ") || glued.is_some() {
            if !current.is_empty() {
                docs.push(current.join("\n"));
                current = Vec::new();
            }
            if let Some(rest) = glued {
                if let Some(comment) = rest.strip_prefix('#') {
                    current.push(format!("#{comment}"));
                } else {
                    current.push(rest.to_string());
                }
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

/// Rendered manifest with document separators normalized to
/// `---` on its own line, so `helm template` output is valid
/// multi-doc YAML that `kubectl apply -f -` accepts. Empty
/// documents are dropped, like upstream Helm.
pub(crate) fn normalize_manifest_separators(rendered: &str) -> String {
    let docs: Vec<String> = split_manifest_docs(rendered)
        .into_iter()
        .map(|doc| doc.trim_matches('\n').to_string())
        .filter(|doc| !doc.trim().is_empty())
        .collect();
    docs.join("\n---\n")
}

/// Job hook outcome from live status (#73): only the `Failed`
/// condition means failure — `status.failed >= 1` with
/// `backoffLimit > 0` may still be retried by the controller.
pub(crate) fn job_hook_outcome(live: &Value) -> Option<bool> {
    crate::types::Job::parse(live).status.outcome()
}

pub(crate) fn helm_apply_manifests(manifests: &[(String, String)]) -> Vec<Value> {
    let mut objects = Vec::new();
    for (_, rendered) in manifests {
        for doc in split_manifest_docs(rendered) {
            let doc = doc.trim();
            if doc.is_empty() {
                continue;
            }
            // Manifest documents are arbitrary kinds (CRDs
            // included): parsed as Value, identity read typed.
            if let Ok(value) = crate::yaml::from_str::<Value>(doc)
                && value.is_object()
                && crate::types::KubeObject::parse(&value).kind.is_some()
            {
                objects.push(value);
            }
        }
    }
    objects
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glued_separator_splits_and_normalizes() {
        // `---\n{{- /* comment */ -}}\napiVersion:` renders
        // glued; both docs must survive and output must be
        // valid multi-doc YAML for `apply -f -`.
        let rendered = "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: one}\n---apiVersion: v1\nkind: ConfigMap\nmetadata: {name: two}\n";
        let docs = split_manifest_docs(rendered);
        assert_eq!(docs.len(), 2, "{docs:?}");
        assert!(docs[1].starts_with("apiVersion: v1"), "{docs:?}");
        let normalized = normalize_manifest_separators(rendered);
        assert!(!normalized.contains("---apiVersion"), "{normalized}");
        let parsed: Vec<Value> = crate::yaml::from_str_multiple(&normalized).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1]["metadata"]["name"], "two");
        let objects = helm_apply_manifests(&[("templates/cm.yaml".into(), rendered.into())]);
        assert_eq!(objects.len(), 2);
        // `---# comment` form too.
        let docs = split_manifest_docs("kind: A\n---# note\nkind: B\n");
        assert_eq!(docs.len(), 2, "{docs:?}");
        assert!(docs[1].contains("# note") && docs[1].contains("kind: B"));
    }

    #[test]
    fn source_comment_flattens_injection() {
        let comment = source_comment("evil\n---\nkind: Secret", "templates/cm.yaml");
        assert!(!comment.contains('\n'), "{comment}");
        assert_eq!(
            source_comment("web", "templates/cm.yaml"),
            "# Source: web/templates/cm.yaml"
        );
    }
}
