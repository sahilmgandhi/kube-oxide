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
/// hook-succeeded, hook-failed). Omitted means upstream's
/// default `before-hook-creation` (#148), so a hook Pod from
/// the previous revision is deleted instead of failing on its
/// immutable spec.
pub(crate) fn hook_delete_policies(object: &Value) -> Vec<String> {
    let policies: Vec<String> = object_annotation(object, "helm.sh/hook-delete-policy")
        .unwrap_or("")
        .split(',')
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .collect();
    if policies.is_empty() {
        vec!["before-hook-creation".to_string()]
    } else {
        policies
    }
}

/// Upstream never deletes CustomResourceDefinition hooks
/// (#148): deleting one cascades to every custom resource of
/// that type cluster-wide.
pub(crate) fn hook_delete_allowed(kind: &str) -> bool {
    kind != "CustomResourceDefinition"
}

/// A hook that ran successfully, pending its phase-end
/// `hook-succeeded` cleanup (#148).
pub(crate) struct HookCleanup {
    pub gvr: crate::resource::Gvr,
    pub namespace: Option<String>,
    pub name: String,
    pub kind: String,
    pub policies: Vec<String>,
}

/// `hook-succeeded` deletions for a completed phase, in
/// reverse run order, CRDs excluded (#148).
pub(crate) fn hook_succeeded_deletions(cleanups: &[HookCleanup]) -> Vec<&HookCleanup> {
    cleanups
        .iter()
        .rev()
        .filter(|c| {
            hook_delete_allowed(&c.kind) && c.policies.iter().any(|p| p == "hook-succeeded")
        })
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
    hook_phase_for(object, None)
}

/// Phase for a specific operation: a multi-event hook
/// (`post-install,pre-upgrade`) is post on install and pre
/// on upgrade, not always pre.
pub(crate) fn hook_phase_for(object: &Value, operation: Option<&str>) -> u8 {
    let hooks = hook_events(object);
    let (pre, post): (&[&str], &[&str]) = match operation {
        Some("install") => (&["pre-install"], &["post-install"]),
        Some("upgrade") => (&["pre-upgrade"], &["post-upgrade"]),
        Some("rollback") => (&["pre-rollback"], &["post-rollback"]),
        Some("uninstall") => (&["pre-delete"], &["post-delete"]),
        _ => (
            &["pre-install", "pre-upgrade", "pre-rollback", "pre-delete"],
            &[
                "post-install",
                "post-upgrade",
                "post-rollback",
                "post-delete",
            ],
        ),
    };
    if hooks.iter().any(|h| pre.contains(&h.as_str())) {
        0
    } else if hooks.iter().any(|h| post.contains(&h.as_str())) {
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

/// Upstream `InstallOrder` (kind_sorter.go): earlier kinds are
/// applied first; unknown kinds (CRs) go last, alphabetical.
const INSTALL_ORDER: &[&str] = &[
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
    "ClusterRoleList",
    "ClusterRoleBinding",
    "ClusterRoleBindingList",
    "Role",
    "RoleList",
    "RoleBinding",
    "RoleBindingList",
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
    "ValidatingWebhookConfiguration",
    "MutatingWebhookConfiguration",
];

/// Upstream `UninstallOrder` (kind_sorter.go): webhooks,
/// ingresses and workloads go before RBAC, ConfigMaps and
/// Namespaces; unknown kinds go last, alphabetical.
const UNINSTALL_ORDER: &[&str] = &[
    "MutatingWebhookConfiguration",
    "ValidatingWebhookConfiguration",
    "APIService",
    "Ingress",
    "IngressClass",
    "CronJob",
    "Job",
    "StatefulSet",
    "HorizontalPodAutoscaler",
    "DeploymentConfig",
    "Deployment",
    "ReplicaSet",
    "ReplicationController",
    "Pod",
    "DaemonSet",
    "Service",
    "RoleBindingList",
    "RoleBinding",
    "RoleList",
    "Role",
    "ClusterRoleBindingList",
    "ClusterRoleBinding",
    "ClusterRoleList",
    "ClusterRole",
    "CustomResourceDefinition",
    "PersistentVolumeClaim",
    "PersistentVolume",
    "StorageClass",
    "ConfigMap",
    "SecretList",
    "Secret",
    "ServiceAccount",
    "PodDisruptionBudget",
    "PodSecurityPolicy",
    "LimitRange",
    "ResourceQuota",
    "NetworkPolicy",
    "Namespace",
];

fn kind_rank(order: &[&str], kind: &str) -> Option<usize> {
    order.iter().position(|k| *k == kind)
}

/// `lessByKind` from kind_sorter.go: known kinds by table rank,
/// unknown kinds last (alphabetical by kind), then name.
fn kind_cmp(order: &[&str], a: &Value, b: &Value) -> std::cmp::Ordering {
    let (ka, kb) = (object_kind(a), object_kind(b));
    match (kind_rank(order, ka), kind_rank(order, kb)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => ka.cmp(kb),
    }
    .then_with(|| obj_name(a).cmp(obj_name(b)))
}

/// Sort apply order (#147): pre-hooks, regular resources by
/// `InstallOrder`, post-hooks; hooks by weight, then kind/name.
pub(crate) fn sort_apply_objects(objects: &mut [Value]) {
    objects.sort_by(|a, b| {
        hook_phase(a).cmp(&hook_phase(b)).then_with(|| {
            if hook_events(a).is_empty() && hook_events(b).is_empty() {
                kind_cmp(INSTALL_ORDER, a, b)
            } else {
                hook_weight(a)
                    .cmp(&hook_weight(b))
                    .then_with(|| kind_cmp(INSTALL_ORDER, a, b))
            }
        })
    });
}

/// Sort uninstall/prune deletion order by `UninstallOrder` (#147).
pub(crate) fn sort_uninstall_objects(objects: &mut [Value]) {
    objects.sort_by(|a, b| kind_cmp(UNINSTALL_ORDER, a, b));
}

/// Ownership metadata errors for `existing` against this release
/// (upstream `checkOwnership`, validate.go). Empty = owned.
fn ownership_errors(existing: &Value, release_name: &str, release_namespace: &str) -> Vec<String> {
    let meta = crate::types::KubeObject::parse(existing).metadata;
    let mut errors = Vec::new();
    if meta.label("app.kubernetes.io/managed-by") != Some("Helm") {
        errors.push(
            "label validation error: missing key \"app.kubernetes.io/managed-by\": \
             must be set to \"Helm\""
                .to_string(),
        );
    }
    if meta.annotation("meta.helm.sh/release-name") != Some(release_name) {
        errors.push(format!(
            "annotation validation error: missing key \"meta.helm.sh/release-name\": \
             must be set to \"{release_name}\""
        ));
    }
    if meta.annotation("meta.helm.sh/release-namespace") != Some(release_namespace) {
        errors.push(format!(
            "annotation validation error: missing key \"meta.helm.sh/release-namespace\": \
             must be set to \"{release_namespace}\""
        ));
    }
    errors
}

/// Reject importing a pre-existing object not owned by this
/// release (#147, upstream `existingResourceConflict`), unless
/// `--take-ownership`. Error wording matches upstream.
pub(crate) fn check_ownership(
    existing: &Value,
    release_name: &str,
    release_namespace: &str,
) -> Result<(), String> {
    let errors = ownership_errors(existing, release_name, release_namespace);
    if errors.is_empty() {
        return Ok(());
    }
    let kind = object_kind(existing);
    let name = obj_name(existing);
    Err(format!(
        "{kind} \"{name}\" in namespace \"{release_namespace}\" exists and cannot be \
         imported into the current release: invalid ownership metadata; {}",
        errors.join("; ")
    ))
}

/// May this release delete `existing`? Only objects it owns
/// (#147, upstream `verifyOwnershipBeforeDelete`).
pub(crate) fn verify_ownership(
    existing: &Value,
    release_name: &str,
    release_namespace: &str,
) -> bool {
    ownership_errors(existing, release_name, release_namespace).is_empty()
}

/// Strip server-owned fields/status so they never enter a patch.
fn strip_server_fields(object: &Value) -> Value {
    let mut object = object.clone();
    if let Some(map) = object.as_object_mut() {
        map.remove("status");
    }
    if let Some(meta) = object.get_mut("metadata").and_then(|m| m.as_object_mut()) {
        for key in [
            "uid",
            "resourceVersion",
            "creationTimestamp",
            "generation",
            "managedFields",
            "selfLink",
        ] {
            meta.remove(key);
        }
    }
    object
}

/// 3-way merge patch for a Helm update (#147): previous stored
/// manifest vs new manifest, against live state. Fields only
/// live (Service clusterIP/nodePort, HPA replicas, webhook
/// injections) are omitted, so they survive; an unchanged
/// Job/PVC patches to a metadata-only/no-op instead of failing
/// on immutable fields. With no previous manifest (new object
/// on upgrade / take-ownership) the original is empty, so the
/// patch carries the full desired state as a merge.
pub(crate) fn helm_three_way_patch(
    original: Option<&Value>,
    modified: &Value,
    live: &Value,
) -> Value {
    let original = original
        .map(strip_server_fields)
        .unwrap_or_else(|| json!({}));
    let modified = strip_server_fields(modified);
    let live = strip_server_fields(live);
    let mut patch = three_way_patch(&original, &modified, &live);
    if let Some(map) = patch.as_object_mut() {
        map.remove("status");
        if let Some(meta) = map.get_mut("metadata").and_then(|m| m.as_object_mut()) {
            for key in [
                "uid",
                "resourceVersion",
                "creationTimestamp",
                "generation",
                "managedFields",
                "selfLink",
            ] {
                meta.remove(key);
            }
            if meta.is_empty() {
                map.remove("metadata");
            }
        }
    }
    patch
}

/// `--wait` readiness of one live object (#147, upstream
/// `ReadyChecker.IsReady`, ready.go).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Readiness {
    Ready,
    NotReady,
    Failed(String),
}

fn status_i64(object: &Value, path: &str) -> i64 {
    object.pointer(path).and_then(|v| v.as_i64()).unwrap_or(0)
}

fn observed_current(object: &Value) -> bool {
    let generation = status_i64(object, "/metadata/generation");
    generation == 0 || status_i64(object, "/status/observedGeneration") >= generation
}

fn condition_true(object: &Value, condition: &str) -> bool {
    object
        .pointer("/status/conditions")
        .and_then(|v| v.as_array())
        .is_some_and(|conditions| {
            conditions.iter().any(|c| {
                c.get("type").and_then(|v| v.as_str()) == Some(condition)
                    && c.get("status").and_then(|v| v.as_str()) == Some("True")
            })
        })
}

pub(crate) fn resource_readiness(live: &Value, wait_for_jobs: bool) -> Readiness {
    use Readiness::{Failed, NotReady, Ready};
    let want = live
        .pointer("/spec/replicas")
        .and_then(|v| v.as_i64())
        .unwrap_or(1);
    match object_kind(live) {
        "Pod" => match live.pointer("/status/phase").and_then(|v| v.as_str()) {
            Some("Succeeded") => Ready,
            Some("Failed") => Failed(format!("pod {} failed", obj_name(live))),
            Some("Running") if condition_true(live, "Ready") => Ready,
            _ => NotReady,
        },
        "Job" => {
            if !wait_for_jobs {
                return Ready;
            }
            let completions = live
                .pointer("/spec/completions")
                .and_then(|v| v.as_i64())
                .unwrap_or(1);
            let backoff_limit = live
                .pointer("/spec/backoffLimit")
                .and_then(|v| v.as_i64())
                .unwrap_or(6);
            if condition_true(live, "Complete")
                || status_i64(live, "/status/succeeded") >= completions
            {
                Ready
            } else if status_i64(live, "/status/failed") > backoff_limit {
                Failed(format!("job {} failed", obj_name(live)))
            } else {
                NotReady
            }
        }
        "Deployment" => {
            if live.pointer("/spec/paused").and_then(|v| v.as_bool()) == Some(true) || want == 0 {
                return Ready;
            }
            if observed_current(live)
                && status_i64(live, "/status/updatedReplicas") >= want
                && status_i64(live, "/status/availableReplicas") >= want
                && status_i64(live, "/status/readyReplicas") >= want
            {
                Ready
            } else {
                NotReady
            }
        }
        "StatefulSet" => {
            let rolling = live
                .pointer("/spec/updateStrategy/type")
                .and_then(|v| v.as_str())
                != Some("OnDelete");
            let revisions_match = !rolling
                || live.pointer("/status/currentRevision")
                    == live.pointer("/status/updateRevision");
            if observed_current(live)
                && status_i64(live, "/status/readyReplicas") >= want
                && (!rolling || status_i64(live, "/status/updatedReplicas") >= want)
                && revisions_match
            {
                Ready
            } else {
                NotReady
            }
        }
        "DaemonSet" => {
            let desired = status_i64(live, "/status/desiredNumberScheduled");
            if observed_current(live)
                && status_i64(live, "/status/numberReady") >= desired
                && status_i64(live, "/status/updatedNumberScheduled") >= desired
            {
                Ready
            } else {
                NotReady
            }
        }
        "ReplicaSet" | "ReplicationController" => {
            if observed_current(live) && status_i64(live, "/status/readyReplicas") >= want {
                Ready
            } else {
                NotReady
            }
        }
        "Service" => {
            let service_type = live
                .pointer("/spec/type")
                .and_then(|v| v.as_str())
                .unwrap_or("ClusterIP");
            if service_type == "ExternalName" {
                return Ready;
            }
            let cluster_ip = live
                .pointer("/spec/clusterIP")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if cluster_ip.is_empty() || cluster_ip == "None" {
                // Headless services are ready once created.
                return if cluster_ip == "None" {
                    Ready
                } else {
                    NotReady
                };
            }
            if service_type == "LoadBalancer"
                && live
                    .pointer("/status/loadBalancer/ingress")
                    .and_then(|v| v.as_array())
                    .is_none_or(|ingress| ingress.is_empty())
            {
                return NotReady;
            }
            Ready
        }
        "PersistentVolumeClaim" => {
            if live.pointer("/status/phase").and_then(|v| v.as_str()) == Some("Bound") {
                Ready
            } else {
                NotReady
            }
        }
        "CustomResourceDefinition" => {
            if condition_true(live, "Established") {
                Ready
            } else {
                NotReady
            }
        }
        _ => Ready,
    }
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

/// Parse rendered manifests strictly: a malformed document
/// must fail the operation, never silently drop the object
/// (upgrade would then prune the live resource and exit 0).
/// NOTES.txt and empty/comment-only docs are skipped.
pub(crate) fn helm_apply_manifests(manifests: &[(String, String)]) -> Result<Vec<Value>> {
    let mut objects = Vec::new();
    for (path, rendered) in manifests {
        if path.ends_with("NOTES.txt") {
            continue;
        }
        for doc in split_manifest_docs(rendered) {
            let doc = doc.trim();
            if doc.is_empty()
                || doc
                    .lines()
                    .all(|line| line.trim().is_empty() || line.trim().starts_with('#'))
            {
                continue;
            }
            let value: Value = crate::yaml::from_str(doc)
                .map_err(|_| anyhow::anyhow!("Error: failed to parse rendered manifest {path}"))?;
            if !value.is_object() || crate::types::KubeObject::parse(&value).kind.is_none() {
                bail!("Error: rendered manifest {path} is not a Kubernetes object");
            }
            objects.push(value);
        }
    }
    Ok(objects)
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
        let objects =
            helm_apply_manifests(&[("templates/cm.yaml".into(), rendered.into())]).unwrap();
        assert_eq!(objects.len(), 2);
        // `---# comment` form too.
        let docs = split_manifest_docs("kind: A\n---# note\nkind: B\n");
        assert_eq!(docs.len(), 2, "{docs:?}");
        assert!(docs[1].contains("# note") && docs[1].contains("kind: B"));
    }

    #[test]
    fn install_uninstall_kind_order_147() {
        let mk = |kind: &str, name: &str| json!({"kind": kind, "metadata": {"name": name}});
        let mut objects = vec![
            mk("ValidatingWebhookConfiguration", "a-hook"),
            mk("Deployment", "app"),
            mk("ConfigMap", "a-cm"),
            mk("ServiceAccount", "z-sa"),
            mk("Namespace", "z-ns"),
            mk("Service", "z-svc"),
            mk("CustomResourceDefinition", "crds"),
            mk("Widget", "w"),
        ];
        sort_apply_objects(&mut objects);
        let kinds: Vec<&str> = objects
            .iter()
            .map(|o| o["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            vec![
                "Namespace",
                "ServiceAccount",
                "ConfigMap",
                "CustomResourceDefinition",
                "Service",
                "Deployment",
                "ValidatingWebhookConfiguration",
                "Widget"
            ]
        );
        sort_uninstall_objects(&mut objects);
        let kinds: Vec<&str> = objects
            .iter()
            .map(|o| o["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds.first(), Some(&"ValidatingWebhookConfiguration"));
        assert_eq!(kinds[kinds.len() - 2], "Namespace"); // unknown Widget last
        assert!(
            kinds.iter().position(|k| *k == "Deployment")
                < kinds.iter().position(|k| *k == "ServiceAccount")
        );
    }

    #[test]
    fn ownership_validation_147() {
        let plain = json!({"kind":"ConfigMap","metadata":{"name":"shared"}});
        let err = check_ownership(&plain, "rel", "team-a").unwrap_err();
        assert!(
            err.contains("cannot be imported into the current release"),
            "{err}"
        );
        assert!(!verify_ownership(&plain, "rel", "team-a"));
        let mut owned = plain.clone();
        stamp_ownership(&mut owned, "rel", "team-a");
        assert!(check_ownership(&owned, "rel", "team-a").is_ok());
        assert!(verify_ownership(&owned, "rel", "team-a"));
        assert!(check_ownership(&owned, "other", "team-a").is_err());
        assert!(!verify_ownership(&owned, "other", "team-a"));
    }

    #[test]
    fn three_way_patch_preserves_live_fields_147() {
        // Service: clusterIP/nodePort allocated live, absent from
        // both manifests -> patch must not unset them.
        let orig = json!({"apiVersion":"v1","kind":"Service","metadata":{"name":"s"},"spec":{"ports":[{"port":80}]}});
        let mut modified = orig.clone();
        modified["spec"]["ports"][0]["targetPort"] = json!(8080);
        let live = json!({"apiVersion":"v1","kind":"Service","metadata":{"name":"s","resourceVersion":"9"},"spec":{"clusterIP":"10.0.0.1","clusterIPs":["10.0.0.1"],"ports":[{"port":80,"nodePort":30080}]}});
        let patch = helm_three_way_patch(Some(&orig), &modified, &live);
        assert!(patch.pointer("/spec/clusterIP").is_none(), "{patch}");
        assert_eq!(
            patch.pointer("/spec/ports/0/targetPort"),
            Some(&json!(8080))
        );
        // Unchanged Job: no spec in patch (immutable fields safe).
        let job = json!({"apiVersion":"batch/v1","kind":"Job","metadata":{"name":"j"},"spec":{"template":{"spec":{"containers":[{"name":"c","image":"busybox"}]}}}});
        let patch = helm_three_way_patch(Some(&job), &job, &job);
        assert!(patch.get("spec").is_none(), "{patch}");
        // HPA replicas live-only: preserved (absent from patch).
        let dep = json!({"kind":"Deployment","metadata":{"name":"d"},"spec":{"template":{}}});
        let mut live = dep.clone();
        live["spec"]["replicas"] = json!(5);
        let patch = helm_three_way_patch(Some(&dep), &dep, &live);
        assert!(patch.pointer("/spec/replicas").is_none(), "{patch}");
    }

    #[test]
    fn readiness_checks_147() {
        // Deployment: old RS ready but generation not observed /
        // new RS not updated -> not ready (broken upgrade case).
        let dep = json!({"kind":"Deployment","metadata":{"name":"d","generation":2},"spec":{"replicas":1},"status":{"observedGeneration":1,"readyReplicas":1,"availableReplicas":1,"updatedReplicas":0}});
        assert_eq!(resource_readiness(&dep, false), Readiness::NotReady);
        let dep = json!({"kind":"Deployment","metadata":{"name":"d","generation":2},"spec":{"replicas":1},"status":{"observedGeneration":2,"readyReplicas":1,"availableReplicas":1,"updatedReplicas":1}});
        assert_eq!(resource_readiness(&dep, false), Readiness::Ready);
        // StatefulSet/DaemonSet/PVC/Service/CRD/Pod.
        assert_eq!(
            resource_readiness(
                &json!({"kind":"StatefulSet","metadata":{"generation":1},"spec":{"replicas":2},"status":{"observedGeneration":1,"readyReplicas":1,"updatedReplicas":2}}),
                false
            ),
            Readiness::NotReady
        );
        assert_eq!(
            resource_readiness(
                &json!({"kind":"DaemonSet","metadata":{"generation":1},"status":{"observedGeneration":1,"desiredNumberScheduled":3,"numberReady":3,"updatedNumberScheduled":3}}),
                false
            ),
            Readiness::Ready
        );
        assert_eq!(
            resource_readiness(
                &json!({"kind":"PersistentVolumeClaim","status":{"phase":"Pending"}}),
                false
            ),
            Readiness::NotReady
        );
        assert_eq!(
            resource_readiness(
                &json!({"kind":"PersistentVolumeClaim","status":{"phase":"Bound"}}),
                false
            ),
            Readiness::Ready
        );
        assert_eq!(
            resource_readiness(
                &json!({"kind":"Service","spec":{"type":"LoadBalancer","clusterIP":"10.0.0.1"},"status":{"loadBalancer":{"ingress":[]}}}),
                false
            ),
            Readiness::NotReady
        );
        assert_eq!(
            resource_readiness(
                &json!({"kind":"Service","spec":{"type":"ClusterIP","clusterIP":"10.0.0.1"}}),
                false
            ),
            Readiness::Ready
        );
        assert_eq!(
            resource_readiness(
                &json!({"kind":"CustomResourceDefinition","status":{"conditions":[{"type":"Established","status":"True"}]}}),
                false
            ),
            Readiness::Ready
        );
        assert_eq!(
            resource_readiness(
                &json!({"kind":"Pod","status":{"phase":"Running","conditions":[{"type":"Ready","status":"False"}]}}),
                false
            ),
            Readiness::NotReady
        );
        // Job: failed within backoffLimit still retrying; completions>1.
        let job = json!({"kind":"Job","spec":{"completions":2,"backoffLimit":3},"status":{"failed":1,"succeeded":1}});
        assert_eq!(resource_readiness(&job, true), Readiness::NotReady);
        let job =
            json!({"kind":"Job","spec":{"completions":1,"backoffLimit":0},"status":{"failed":1}});
        assert!(matches!(
            resource_readiness(&job, true),
            Readiness::Failed(_)
        ));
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

    #[test]
    fn malformed_manifest_errors_not_dropped() {
        let bad = vec![(
            "templates/deploy.yaml".into(),
            "kind: Deployment\nmetadata: [unclosed".into(),
        )];
        assert!(helm_apply_manifests(&bad).is_err());
        let no_kind = vec![("templates/x.yaml".into(), "foo: bar".into())];
        assert!(helm_apply_manifests(&no_kind).is_err());
        let notes = vec![("templates/NOTES.txt".into(), "hello".into())];
        assert_eq!(helm_apply_manifests(&notes).unwrap().len(), 0);
    }
}
