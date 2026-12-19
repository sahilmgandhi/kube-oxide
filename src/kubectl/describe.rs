// SPDX-License-Identifier: Apache-2.0
//! Per-kind `describe` renderers and the client-side apply
//! three-way merge patch.

use super::*;
use crate::describe::{annotations_kv, condition_lines, container_lines, kv_lines, labels_kv};

mod resources;
mod workloads;
#[allow(unused_imports)]
pub(crate) use resources::*;
#[allow(unused_imports)]
pub(crate) use workloads::*;

/// JSON-pointer field accessors for the per-kind describe
/// renderers: missing/wrong-typed fields read as ""/0.
pub(crate) fn ptr_string(obj: &Value, ptr: &str) -> String {
    obj.pointer(ptr)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

pub(crate) fn ptr_i64(obj: &Value, ptr: &str) -> i64 {
    obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0)
}

/// Client-side apply three-way merge patch, kubectl style:
/// original = last-applied annotation, modified = new manifest,
/// current = live object. Fields removed from the manifest since
/// last apply are deleted; everything else in modified wins.
pub fn three_way_patch(original: &Value, modified: &Value, current: &Value) -> Value {
    match (original, modified, current) {
        (Value::Object(orig), Value::Object(modi), Value::Object(curr)) => {
            let mut patch = serde_json::Map::new();
            for (key, modi_val) in modi {
                let orig_val = orig.get(key).cloned().unwrap_or(Value::Null);
                let curr_val = curr.get(key).cloned().unwrap_or(Value::Null);
                if *modi_val != curr_val {
                    patch.insert(key.clone(), three_way_patch(&orig_val, modi_val, &curr_val));
                }
            }
            for key in orig.keys() {
                if !modi.contains_key(key) && curr.contains_key(key) {
                    patch.insert(key.clone(), Value::Null);
                }
            }
            Value::Object(patch)
        }
        (Value::Array(orig), Value::Array(modi), Value::Array(curr)) => {
            // Lists of named maps (containers, env, ports) merge by name;
            // other lists replace wholesale when changed.
            let named = |arr: &[Value]| {
                arr.iter()
                    .all(|v| v.get("name").and_then(|n| n.as_str()).is_some())
            };
            if named(modi) && named(curr) && !modi.is_empty() {
                let mut result: Vec<Value> = Vec::new();
                for modi_item in modi {
                    let name = modi_item.get("name").and_then(|n| n.as_str()).unwrap_or("");
                    let orig_item = orig
                        .iter()
                        .find(|v| v.get("name").and_then(|n| n.as_str()) == Some(name))
                        .cloned()
                        .unwrap_or(Value::Null);
                    let curr_item = curr
                        .iter()
                        .find(|v| v.get("name").and_then(|n| n.as_str()) == Some(name))
                        .cloned()
                        .unwrap_or(Value::Null);
                    // Start from current, apply three-way changes.
                    let mut merged = curr_item.clone();
                    if let (Value::Object(merged_map), Value::Object(patch_map)) = (
                        &mut merged,
                        three_way_patch(&orig_item, modi_item, &curr_item),
                    ) {
                        for (k, v) in patch_map {
                            if v.is_null() {
                                merged_map.remove(&k);
                            } else {
                                merged_map.insert(k, v);
                            }
                        }
                    } else if merged.is_null() {
                        merged = modi_item.clone();
                    }
                    result.push(merged);
                }
                // Items only in current and not in original stay
                // (added by someone else); items in original but
                // removed from modified are dropped.
                for curr_item in curr {
                    let name = curr_item.get("name").and_then(|n| n.as_str()).unwrap_or("");
                    let in_modi = modi
                        .iter()
                        .any(|v| v.get("name").and_then(|n| n.as_str()) == Some(name));
                    let in_orig = orig
                        .iter()
                        .any(|v| v.get("name").and_then(|n| n.as_str()) == Some(name));
                    if !in_modi && !in_orig {
                        result.push(curr_item.clone());
                    }
                }
                Value::Array(result)
            } else {
                modified.clone()
            }
        }
        _ => modified.clone(),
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
}
