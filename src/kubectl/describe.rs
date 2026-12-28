// SPDX-License-Identifier: Apache-2.0
//! Per-kind `describe` renderers and the client-side apply
//! three-way merge patch.

use super::*;
use crate::describe::{annotations_kv, condition_lines, container_lines, kv_lines, labels_kv};

mod resources;
mod workloads;
pub(crate) use resources::*;
pub(crate) use workloads::*;

/// Strategic-merge list merge key for a field, from the built-in
/// OpenAPI `patchMergeKey`s kubectl reads from the schema (#142).
/// `None` = replace-list. Only known merge lists key by name;
/// unknown named lists replace wholesale (atomic server-side).
fn merge_key(field: Option<&str>, arrays: &[&[Value]]) -> Option<&'static str> {
    let candidate: &'static str = match field {
        Some("volumeMounts") => "mountPath",
        Some("volumeDevices") => "devicePath",
        Some("ports") => {
            if arrays
                .iter()
                .flat_map(|a| a.iter())
                .any(|v| v.get("containerPort").is_some())
            {
                "containerPort"
            } else {
                "port"
            }
        }
        Some("topologySpreadConstraints") => "topologyKey",
        Some("tolerations") => "key",
        Some("hostAliases") => "ip",
        Some("ownerReferences") => "uid",
        Some("conditions" | "metrics") => "type",
        Some("paths") => "path",
        Some("rules") => {
            // Ingress rules merge by host; RBAC/NetworkPolicy
            // rules have no host and replace.
            if arrays
                .iter()
                .flat_map(|a| a.iter())
                .all(|v| v.get("host").is_some())
                && arrays.iter().any(|a| !a.is_empty())
            {
                "host"
            } else {
                return None;
            }
        }
        // Only known SMP merge lists key by name. Atomic named
        // lists (subjects, webhooks, versions, ...) must replace
        // wholesale: a sparse name-keyed patch wipes siblings
        // server-side.
        Some(
            "containers"
            | "initContainers"
            | "ephemeralContainers"
            | "env"
            | "volumes"
            | "imagePullSecrets"
            | "sysctls"
            | "resourceClaims"
            | "claims",
        ) => "name",
        _ => return None,
    };
    // Every item in the first two arrays (original/modified, or
    // base/patch) must carry a unique merge-key value; live-only
    // items without one are simply left untouched.
    for arr in arrays.iter().take(2) {
        let mut seen: Vec<&Value> = Vec::new();
        for item in *arr {
            let key_val = item.get(candidate)?;
            if seen.contains(&key_val) {
                return None;
            }
            seen.push(key_val);
        }
    }
    Some(candidate)
}

fn find_by_key<'a>(arr: &'a [Value], key: &str, key_val: &Value) -> Option<&'a Value> {
    arr.iter().find(|v| v.get(key) == Some(key_val))
}

/// Client-side apply three-way strategic merge patch, kubectl
/// style (#142): original = last-applied annotation, modified =
/// new manifest, current = live object.
///
/// The patch is the sparse original->modified diff, not a merged
/// copy of the live object: a field unchanged since last apply is
/// omitted even when the apiserver/webhooks diverged live
/// (defaults like `livenessProbe.periodSeconds`, injected
/// `resources.limits`), so a no-op re-apply is `{}` and live
/// sibling keys are never wiped. Fields removed from the
/// manifest since last apply are deleted (`null` for map keys,
/// `$patch: delete` for merge-list items still present live);
/// items only in current (sidecars, webhook additions) stay.
pub fn three_way_patch(original: &Value, modified: &Value, current: &Value) -> Value {
    three_way_patch_inner(None, original, modified, current).unwrap_or_else(|| json!({}))
}

fn three_way_patch_inner(
    field: Option<&str>,
    original: &Value,
    modified: &Value,
    current: &Value,
) -> Option<Value> {
    // Already at the desired value live, or unchanged since last
    // apply (preserve live defaults/divergence): no patch.
    if modified == current || modified == original {
        return None;
    }
    match modified {
        Value::Object(modi) => {
            // $patch: delete/replace/merge directives pass through.
            if modi.contains_key("$patch") {
                return Some(modified.clone());
            }
            let orig = original.as_object();
            let curr = current.as_object();
            let mut patch = serde_json::Map::new();
            for (key, modi_val) in modi {
                if key.starts_with('$') {
                    // $setElementOrder/<field>,
                    // $deleteFromPrimitiveList/<field>, ...
                    patch.insert(key.clone(), modi_val.clone());
                    continue;
                }
                let orig_val = orig.and_then(|m| m.get(key)).unwrap_or(&Value::Null);
                let curr_val = curr.and_then(|m| m.get(key)).unwrap_or(&Value::Null);
                if let Some(sub) = three_way_patch_inner(Some(key), orig_val, modi_val, curr_val) {
                    patch.insert(key.clone(), sub);
                }
            }
            if let Some(orig) = orig {
                for key in orig.keys() {
                    if !modi.contains_key(key)
                        && !key.starts_with('$')
                        && curr.is_some_and(|m| m.contains_key(key))
                    {
                        patch.insert(key.clone(), Value::Null);
                    }
                }
            }
            (!patch.is_empty()).then_some(Value::Object(patch))
        }
        Value::Array(modi) => {
            let empty: &[Value] = &[];
            let orig = original.as_array().map(|a| a.as_slice()).unwrap_or(empty);
            let curr = current.as_array().map(|a| a.as_slice()).unwrap_or(empty);
            let Some(key) = merge_key(field, &[orig, modi, curr]) else {
                // Replace-list (or unkeyable items): wholesale.
                return Some(modified.clone());
            };
            let mut result: Vec<Value> = Vec::new();
            for modi_item in modi {
                if modi_item.get("$patch").is_some() {
                    result.push(modi_item.clone());
                    continue;
                }
                let key_val = modi_item.get(key).expect("merge_key checked");
                let orig_item = find_by_key(orig, key, key_val).unwrap_or(&Value::Null);
                let curr_item = find_by_key(curr, key, key_val).unwrap_or(&Value::Null);
                if let Some(Value::Object(mut sub)) =
                    three_way_patch_inner(field, orig_item, modi_item, curr_item)
                {
                    sub.insert(key.to_string(), key_val.clone());
                    result.push(Value::Object(sub));
                }
            }
            for orig_item in orig {
                let Some(key_val) = orig_item.get(key) else {
                    continue;
                };
                if find_by_key(modi, key, key_val).is_none()
                    && find_by_key(curr, key, key_val).is_some()
                {
                    result.push(json!({key: key_val, "$patch": "delete"}));
                }
            }
            (!result.is_empty()).then_some(Value::Array(result))
        }
        _ => Some(modified.clone()),
    }
}

/// Apply a strategic merge patch locally (#142): objects merge
/// recursively, `null` deletes a map key, merge lists merge by
/// their merge key honoring `$patch: delete/replace`,
/// `$deleteFromPrimitiveList/<field>` and
/// `$setElementOrder/<field>`. Used to materialize the merged
/// object where SMP cannot be sent (CRDs) or must not be
/// (diff's empty-patch case).
pub(crate) fn apply_strategic_patch(base: &mut Value, patch: &Value) {
    apply_strategic_patch_inner(None, base, patch);
}

fn strip_patch_directives(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(k, _)| !k.starts_with('$'))
                .map(|(k, v)| (k.clone(), strip_patch_directives(v)))
                .collect(),
        ),
        Value::Array(arr) => Value::Array(arr.iter().map(strip_patch_directives).collect()),
        other => other.clone(),
    }
}

fn apply_strategic_patch_inner(field: Option<&str>, base: &mut Value, patch: &Value) {
    match patch {
        Value::Object(patch_map) => {
            match patch_map.get("$patch").and_then(|v| v.as_str()) {
                Some("delete") => {
                    *base = Value::Null;
                    return;
                }
                Some("replace") => {
                    *base = strip_patch_directives(patch);
                    return;
                }
                _ => {}
            }
            if !base.is_object() {
                *base = json!({});
            }
            let base_map = base.as_object_mut().expect("object");
            // Normal keys first, $-directives after, so element
            // order/deletion directives see the merged list.
            for (key, patch_val) in patch_map.iter().filter(|(k, _)| !k.starts_with('$')) {
                if patch_val.is_null()
                    || patch_val.get("$patch").and_then(|v| v.as_str()) == Some("delete")
                {
                    base_map.remove(key);
                } else {
                    let entry = base_map.entry(key.clone()).or_insert(Value::Null);
                    apply_strategic_patch_inner(Some(key), entry, patch_val);
                }
            }
            for (key, patch_val) in patch_map.iter().filter(|(k, _)| k.starts_with('$')) {
                if let Some(list_field) = key.strip_prefix("$deleteFromPrimitiveList/") {
                    if let (Some(list), Some(delete)) = (
                        base_map.get_mut(list_field).and_then(|v| v.as_array_mut()),
                        patch_val.as_array(),
                    ) {
                        list.retain(|item| !delete.contains(item));
                    }
                } else if let Some(list_field) = key.strip_prefix("$setElementOrder/")
                    && let (Some(list), Some(order)) = (
                        base_map.get_mut(list_field).and_then(|v| v.as_array_mut()),
                        patch_val.as_array(),
                    )
                {
                    let key_name = merge_key(Some(list_field), &[list.as_slice(), order]);
                    let mut reordered: Vec<Value> = Vec::new();
                    for wanted in order {
                        let pos = list.iter().position(|item| match key_name {
                            Some(k) => item.get(k).is_some() && item.get(k) == wanted.get(k),
                            None => item == wanted,
                        });
                        if let Some(pos) = pos {
                            reordered.push(list.remove(pos));
                        }
                    }
                    reordered.append(list);
                    *list = reordered;
                }
            }
        }
        Value::Array(patch_arr) => {
            let empty: &[Value] = &[];
            let base_arr = base.as_array().map(|a| a.as_slice()).unwrap_or(empty);
            let Some(key) = merge_key(field, &[base_arr, patch_arr]) else {
                *base = strip_patch_directives(patch);
                return;
            };
            if !base.is_array() {
                *base = json!([]);
            }
            let base_arr = base.as_array_mut().expect("array");
            for patch_item in patch_arr {
                let Some(key_val) = patch_item.get(key).cloned() else {
                    continue;
                };
                if patch_item.get("$patch").and_then(|v| v.as_str()) == Some("delete") {
                    base_arr.retain(|item| item.get(key) != Some(&key_val));
                } else if let Some(existing) = base_arr
                    .iter_mut()
                    .find(|item| item.get(key) == Some(&key_val))
                {
                    apply_strategic_patch_inner(field, existing, patch_item);
                } else {
                    base_arr.push(strip_patch_directives(patch_item));
                }
            }
        }
        _ => *base = patch.clone(),
    }
}

/// Convert a strategic merge patch to an equivalent JSON merge
/// patch against `current` (#142): merge lists expand to the
/// full merged list (merge patch replaces arrays wholesale),
/// `null` deletions are kept. For GVKs without an SMP schema
/// (CRDs), where the apiserver rejects strategic merge patch.
pub(crate) fn strategic_to_merge_patch(current: &Value, patch: &Value) -> Value {
    strategic_to_merge_patch_inner(None, current, patch)
}

fn strategic_to_merge_patch_inner(field: Option<&str>, current: &Value, patch: &Value) -> Value {
    match patch {
        Value::Object(patch_map) => {
            if patch_map.get("$patch").and_then(|v| v.as_str()) == Some("replace") {
                return strip_patch_directives(patch);
            }
            let mut out = serde_json::Map::new();
            // Normal keys first, $-directives after: a
            // $setElementOrder for a list also patched here must
            // win over the plain merged list.
            let ordered = patch_map
                .iter()
                .filter(|(k, _)| !k.starts_with('$'))
                .chain(patch_map.iter().filter(|(k, _)| k.starts_with('$')));
            for (key, patch_val) in ordered {
                if let Some(list_field) = key
                    .strip_prefix("$deleteFromPrimitiveList/")
                    .or_else(|| key.strip_prefix("$setElementOrder/"))
                {
                    let mut merged = current.clone();
                    apply_strategic_patch_inner(field, &mut merged, patch);
                    if let Some(list) = merged.get(list_field) {
                        out.insert(list_field.to_string(), list.clone());
                    }
                } else if key.starts_with('$') {
                    continue;
                } else if patch_val.is_null()
                    || patch_val.get("$patch").and_then(|v| v.as_str()) == Some("delete")
                {
                    out.insert(key.clone(), Value::Null);
                } else {
                    let curr_val = current.get(key).unwrap_or(&Value::Null);
                    out.insert(
                        key.clone(),
                        strategic_to_merge_patch_inner(Some(key), curr_val, patch_val),
                    );
                }
            }
            Value::Object(out)
        }
        Value::Array(_) => {
            let mut merged = if current.is_array() {
                current.clone()
            } else {
                json!([])
            };
            apply_strategic_patch_inner(field, &mut merged, patch);
            merged
        }
        _ => patch.clone(),
    }
}

/// kubectl-style describe for the common kinds; falls back to the
/// shared describe for everything else.
pub fn describe_kubectl(def: &ResourceDef, obj: &Value) -> Vec<String> {
    match def.gvr.resource.as_str() {
        "deployments" => describe_deployments(def, obj),
        "services" => describe_services(def, obj),
        "pods" => describe_pods(def, obj),
        "nodes" => describe_nodes(def, obj),
        "statefulsets" | "daemonsets" | "replicasets" => describe_controllers(def, obj),
        "jobs" => describe_jobs(def, obj),
        "cronjobs" => describe_cronjobs(def, obj),
        "ingresses" => describe_ingresses(def, obj),
        "persistentvolumeclaims" => describe_pvcs(def, obj),
        "configmaps" | "secrets" => describe_configmaps_secrets(def, obj),
        "namespaces" => describe_namespaces(def, obj),
        "serviceaccounts" => describe_serviceaccounts(def, obj),
        "roles" | "clusterroles" => describe_roles(def, obj),
        "rolebindings" | "clusterrolebindings" => describe_rolebindings(def, obj),
        "horizontalpodautoscalers" => describe_hpas(def, obj),
        "networkpolicies" => describe_networkpolicies(def, obj),
        "storageclasses" => describe_storageclasses(def, obj),
        "persistentvolumes" => describe_pvs(def, obj),
        "endpoints" | "endpointslices" => describe_endpoints(def, obj),
        "leases" => describe_leases(def, obj),
        _ => crate::describe::describe_lines(def, obj),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn three_way_and_kv() {
        let orig = serde_json::json!({"a":1,"b":2});
        let modified = serde_json::json!({"a":9});
        let current = serde_json::json!({"a":1,"b":2,"c":3});
        let patch = three_way_patch(&orig, &modified, &current);
        assert_eq!(patch["a"], 9);
        assert!(patch.get("b").map(|v| v.is_null()).unwrap_or(false));
        assert_eq!(kv_lines(&[("Name".into(), "x".into())], 6), ["Name: x"]);
    }

    #[test]
    fn three_way_noop_preserves_live_defaults_142() {
        // Exact #142 repro: apiserver defaulted scheme/periodSeconds
        // (and a webhook added resources.limits); re-applying the
        // unchanged manifest must produce an empty patch, not
        // {"livenessProbe":{"httpGet":{}}} wiping path/port.
        let manifest = serde_json::json!({"spec":{"template":{"spec":{"containers":[
            {"name":"web","image":"nginx:1",
             "livenessProbe":{"httpGet":{"path":"/health","port":8080}},
             "ports":[{"containerPort":8080}],
             "volumeMounts":[{"name":"data","mountPath":"/data"}]}
        ]}}}});
        let mut current = manifest.clone();
        let container = &mut current["spec"]["template"]["spec"]["containers"][0];
        container["livenessProbe"]["httpGet"]["scheme"] = serde_json::json!("HTTP");
        container["livenessProbe"]["periodSeconds"] = serde_json::json!(10);
        container["resources"] = serde_json::json!({"limits":{"cpu":"500m"}});
        container["ports"][0]["protocol"] = serde_json::json!("TCP");
        let patch = three_way_patch(&manifest, &manifest, &current);
        assert_eq!(patch, serde_json::json!({}), "no-op patch: {patch}");
    }

    #[test]
    fn strategic_patch_materializes_for_merge_patch_142() {
        // CRD fallback: sparse SMP expands to a JSON merge patch
        // whose arrays are the full merged lists, preserving
        // live-only items/fields and honoring $patch: delete,
        // $deleteFromPrimitiveList and $setElementOrder.
        let current = serde_json::json!({
            "spec": {"containers": [
                {"name": "web", "image": "nginx:1",
                 "resources": {"limits": {"cpu": "500m"}}},
                {"name": "sidecar", "image": "proxy:1"},
                {"name": "injected", "image": "mesh:1"}],
             "args": ["a", "b", "c"]},
            "metadata": {"labels": {"keep": "1", "drop": "2"}}
        });
        let patch = serde_json::json!({
            "spec": {"containers": [
                {"name": "web", "image": "nginx:2"},
                {"name": "sidecar", "$patch": "delete"}],
             "$deleteFromPrimitiveList/args": ["b"],
             "$setElementOrder/containers": [
                 {"name": "injected"}, {"name": "web"}]},
            "metadata": {"labels": {"drop": null}}
        });
        let merge = strategic_to_merge_patch(&current, &patch);
        assert_eq!(
            merge["spec"]["containers"],
            serde_json::json!([
                {"name": "injected", "image": "mesh:1"},
                {"name": "web", "image": "nginx:2",
                 "resources": {"limits": {"cpu": "500m"}}}
            ]),
            "{merge}"
        );
        assert_eq!(merge["spec"]["args"], serde_json::json!(["a", "c"]));
        assert_eq!(merge["metadata"]["labels"]["drop"], Value::Null);
        let mut merged = current.clone();
        apply_strategic_patch(&mut merged, &patch);
        assert_eq!(merged["spec"]["args"], serde_json::json!(["a", "c"]));
        assert!(merged.pointer("/metadata/labels/drop").is_none());
        assert_eq!(
            merged["spec"]["containers"][0]["name"],
            serde_json::json!("injected")
        );
    }

    #[test]
    fn three_way_atomic_named_lists_replace_wholesale() {
        // subjects/webhooks/versions are atomic lists: a sparse
        // name-keyed patch would wipe siblings server-side.
        for field in ["subjects", "webhooks", "versions"] {
            let orig = serde_json::json!({field: [{"name":"a","x":1},{"name":"b","x":2}]});
            let modi = serde_json::json!({field: [{"name":"a","x":9},{"name":"b","x":2}]});
            let patch = three_way_patch(&orig, &modi, &orig);
            assert_eq!(patch[field], modi[field], "{field}: {patch}");
        }
    }

    #[test]
    fn three_way_sparse_merge_keys_and_delete_142() {
        let orig = serde_json::json!({"spec":{"template":{"spec":{
            "containers":[
                {"name":"web","image":"nginx:1",
                 "ports":[{"containerPort":8080},{"containerPort":9090}],
                 "volumeMounts":[{"name":"data","mountPath":"/data"},
                                 {"name":"data","mountPath":"/other"}]},
                {"name":"sidecar","image":"proxy:1"}],
            "volumes":[{"name":"data","emptyDir":{}}]
        }}}});
        let mut modi = orig.clone();
        let containers = &mut modi["spec"]["template"]["spec"]["containers"];
        containers[0]["image"] = serde_json::json!("nginx:2");
        containers[0]["ports"] = serde_json::json!([{"containerPort":8080}]);
        containers[0]["volumeMounts"] =
            serde_json::json!([{"name":"data","mountPath":"/data","readOnly":true}]);
        containers.as_array_mut().unwrap().truncate(1);
        let mut current = orig.clone();
        current["spec"]["template"]["spec"]["containers"][0]["resources"] =
            serde_json::json!({"limits":{"cpu":"500m"}});
        let patch = three_way_patch(&orig, &modi, &current);
        let patched = &patch["spec"]["template"]["spec"]["containers"];
        // Sparse SMP: only the changed container (by name) plus a
        // $patch:delete for the removed sidecar; no resources wipe.
        assert_eq!(
            patched,
            &serde_json::json!([
                {"name":"web","image":"nginx:2",
                 "ports":[{"containerPort":9090,"$patch":"delete"}],
                 "volumeMounts":[{"mountPath":"/data","readOnly":true},
                                 {"mountPath":"/other","$patch":"delete"}]},
                {"name":"sidecar","$patch":"delete"}
            ]),
            "patch: {patch}"
        );
    }
}
