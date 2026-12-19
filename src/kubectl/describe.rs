// SPDX-License-Identifier: Apache-2.0
//! kubectl::describe — split from the former monolithic kubectl.rs.

use super::*;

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

pub(crate) fn kv_lines(pairs: &[(String, String)], width: usize) -> Vec<String> {
    pairs
        .iter()
        .map(|(k, v)| format!("{:<width$}{v}", format!("{k}:"), width = width))
        .collect()
}

pub(crate) fn labels_kv(obj: &Value, ptr: &str) -> String {
    match obj.pointer(ptr).and_then(|v| v.as_object()) {
        Some(map) if !map.is_empty() => map
            .iter()
            .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
            .collect::<Vec<_>>()
            .join(","),
        _ => "<none>".into(),
    }
}

pub(crate) fn annotations_kv(obj: &Value) -> String {
    match obj
        .pointer("/metadata/annotations")
        .and_then(|v| v.as_object())
    {
        Some(map) if !map.is_empty() => {
            let rendered: Vec<String> = map
                .iter()
                .filter(|(k, _)| *k != "kubectl.kubernetes.io/last-applied-configuration")
                .map(|(k, v)| format!("{k}: {}", v.as_str().unwrap_or("")))
                .collect();
            if rendered.is_empty() {
                "<none>".into()
            } else {
                rendered.join("\n                        ")
            }
        }
        _ => "<none>".into(),
    }
}

pub(crate) fn container_lines(containers: &[Value], statuses: &[Value]) -> Vec<String> {
    let mut lines = Vec::new();
    for container in containers {
        let name = container.get("name").and_then(|v| v.as_str()).unwrap_or("");
        lines.push(format!("   {name}:"));
        let status = statuses
            .iter()
            .find(|s| s.get("name").and_then(|v| v.as_str()) == Some(name));
        if let Some(status) = status
            && let Some(id) = status.get("containerID").and_then(|v| v.as_str())
        {
            lines.push(format!("    Container ID:  {id}"));
        }
        lines.push(format!(
            "    Image:         {}",
            container
                .get("image")
                .and_then(|v| v.as_str())
                .unwrap_or("")
        ));
        if let Some(ports) = container.get("ports").and_then(|v| v.as_array()) {
            for port in ports {
                lines.push(format!(
                    "    Port:          {}/{}",
                    port.get("containerPort")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0),
                    port.get("protocol")
                        .and_then(|v| v.as_str())
                        .unwrap_or("TCP")
                ));
            }
        }
        for (label, field) in [("Limits", "limits"), ("Requests", "requests")] {
            if let Some(resources) = container
                .pointer(&format!("/resources/{field}"))
                .and_then(|v| v.as_object())
                && !resources.is_empty()
            {
                lines.push(format!("    {label}:"));
                for (k, v) in resources {
                    lines.push(format!("      {k}:  {}", v.as_str().unwrap_or("")));
                }
            }
        }
        match container.get("env").and_then(|v| v.as_array()) {
            Some(env) if !env.is_empty() => {
                lines.push("    Environment:".into());
                for e in env {
                    lines.push(format!(
                        "      {}:  {}",
                        e.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                        e.get("value").and_then(|v| v.as_str()).unwrap_or("")
                    ));
                }
            }
            _ => lines.push("    Environment:   <none>".into()),
        }
        match container.get("volumeMounts").and_then(|v| v.as_array()) {
            Some(mounts) if !mounts.is_empty() => {
                lines.push("    Mounts:".into());
                for m in mounts {
                    lines.push(format!(
                        "      {} from {} ({})",
                        m.get("mountPath").and_then(|v| v.as_str()).unwrap_or(""),
                        m.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                        if m.get("readOnly").and_then(|v| v.as_bool()) == Some(true) {
                            "ro"
                        } else {
                            "rw"
                        }
                    ));
                }
            }
            _ => lines.push("    Mounts:        <none>".into()),
        }
        if let Some(status) = status {
            let state = status
                .pointer("/state/running")
                .map(|_| "Running")
                .or_else(|| {
                    status
                        .pointer("/state/waiting/reason")
                        .and_then(|v| v.as_str())
                        .map(|_| "Waiting")
                })
                .or_else(|| {
                    status
                        .pointer("/state/terminated/reason")
                        .and_then(|v| v.as_str())
                        .map(|_| "Terminated")
                })
                .unwrap_or("Unknown");
            lines.push(format!("    State:         {state}"));
            lines.push(format!(
                "    Ready:         {}",
                status
                    .get("ready")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            ));
            lines.push(format!(
                "    Restart Count: {}",
                status
                    .get("restartCount")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0)
            ));
        }
    }
    lines
}

/// kubectl-style describe for the common kinds; falls back to the
/// shared describe for everything else.
pub fn describe_kubectl(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    match def.gvr.resource.as_str() {
        "deployments" => {
            let desired = i("/spec/replicas");
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Namespace".into(), obj_namespace(obj).into()),
                    ("CreationTimestamp".into(), s("/metadata/creationTimestamp")),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                    (
                        "Selector".into(),
                        labels_kv(obj, "/spec/selector/matchLabels"),
                    ),
                    (
                        "Replicas".into(),
                        format!(
                            "{desired} desired | {} updated | {} total | {} available | {} unavailable",
                            i("/status/updatedReplicas"),
                            i("/status/replicas"),
                            i("/status/availableReplicas"),
                            i("/status/unavailableReplicas")
                        ),
                    ),
                    (
                        "StrategyType".into(),
                        obj.pointer("/spec/strategy/type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("RollingUpdate")
                            .into(),
                    ),
                    (
                        "RollingUpdateStrategy".into(),
                        format!(
                            "{} max unavailable, {} max surge",
                            obj.pointer("/spec/strategy/rollingUpdate/maxUnavailable")
                                .map(|v| v
                                    .as_str()
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| v.to_string()))
                                .unwrap_or_else(|| "25%".into()),
                            obj.pointer("/spec/strategy/rollingUpdate/maxSurge")
                                .map(|v| v
                                    .as_str()
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| v.to_string()))
                                .unwrap_or_else(|| "25%".into())
                        ),
                    ),
                    (
                        "MinReadySeconds".into(),
                        i("/spec/minReadySeconds").to_string(),
                    ),
                ],
                24,
            );
            lines.push("Pod Template:".into());
            lines.push(format!(
                "  Labels:       {}",
                labels_kv(obj, "/spec/template/metadata/labels")
            ));
            lines.push("  Containers:".into());
            let containers = obj
                .pointer("/spec/template/spec/containers")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            lines.extend(container_lines(&containers, &[]));
            if let Some(conditions) = obj.pointer("/status/conditions").and_then(|v| v.as_array()) {
                lines.push("Conditions:".into());
                lines.push("  Type           Status  Reason".into());
                for cond in conditions {
                    lines.push(format!(
                        "  {:<15}{:<8}{}",
                        cond.get("type").and_then(|v| v.as_str()).unwrap_or(""),
                        cond.get("status").and_then(|v| v.as_str()).unwrap_or(""),
                        cond.get("reason").and_then(|v| v.as_str()).unwrap_or("")
                    ));
                }
            }
            lines
        }
        "services" => {
            let mut pairs = vec![
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                ("Annotations".into(), annotations_kv(obj)),
                ("Selector".into(), labels_kv(obj, "/spec/selector")),
                (
                    "Type".into(),
                    obj.pointer("/spec/type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("ClusterIP")
                        .into(),
                ),
                ("IP".into(), s("/spec/clusterIP")),
            ];
            if let Some(ports) = obj.pointer("/spec/ports").and_then(|v| v.as_array()) {
                for port in ports {
                    pairs.push((
                        "Port".into(),
                        format!(
                            "{}  {}/{}",
                            port.get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<unset>"),
                            port.get("port").and_then(|v| v.as_i64()).unwrap_or(0),
                            port.get("protocol")
                                .and_then(|v| v.as_str())
                                .unwrap_or("TCP")
                        ),
                    ));
                    pairs.push((
                        "TargetPort".into(),
                        format!(
                            "{}/{}",
                            port.get("targetPort")
                                .map(|v| v.to_string().trim_matches('"').to_string())
                                .unwrap_or_default(),
                            port.get("protocol")
                                .and_then(|v| v.as_str())
                                .unwrap_or("TCP")
                        ),
                    ));
                    if let Some(node_port) = port.get("nodePort").and_then(|v| v.as_i64()) {
                        pairs.push(("NodePort".into(), node_port.to_string()));
                    }
                }
            }
            pairs.push((
                "Session Affinity".into(),
                obj.pointer("/spec/sessionAffinity")
                    .and_then(|v| v.as_str())
                    .unwrap_or("None")
                    .into(),
            ));
            kv_lines(&pairs, 24)
        }
        "pods" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Namespace".into(), obj_namespace(obj).into()),
                    ("Priority".into(), i("/spec/priority").to_string()),
                    ("Node".into(), s("/spec/nodeName")),
                    ("Start Time".into(), s("/status/startTime")),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                    ("Status".into(), s("/status/phase")),
                    ("IP".into(), s("/status/podIP")),
                ],
                16,
            );
            lines.push("Containers:".into());
            let containers = obj
                .pointer("/spec/containers")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let statuses = obj
                .pointer("/status/containerStatuses")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            lines.extend(container_lines(&containers, &statuses));
            if let Some(conditions) = obj.pointer("/status/conditions").and_then(|v| v.as_array()) {
                lines.push("Conditions:".into());
                lines.push("  Type                        Status".into());
                for cond in conditions {
                    lines.push(format!(
                        "  {:<28}{}",
                        cond.get("type").and_then(|v| v.as_str()).unwrap_or(""),
                        cond.get("status").and_then(|v| v.as_str()).unwrap_or("")
                    ));
                }
            }
            lines
        }
        "nodes" => {
            let roles: Vec<&str> = obj
                .pointer("/metadata/labels")
                .and_then(|v| v.as_object())
                .map(|labels| {
                    labels
                        .keys()
                        .filter_map(|k| k.strip_prefix("node-role.kubernetes.io/"))
                        .collect()
                })
                .unwrap_or_default();
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    (
                        "Roles".into(),
                        if roles.is_empty() {
                            "<none>".into()
                        } else {
                            roles.join(",")
                        },
                    ),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                    ("CreationTimestamp".into(), s("/metadata/creationTimestamp")),
                    ("ProviderID".into(), s("/spec/providerID")),
                ],
                20,
            );
            if let Some(addrs) = obj.pointer("/status/addresses").and_then(|v| v.as_array()) {
                lines.push("Addresses:".into());
                for addr in addrs {
                    lines.push(format!(
                        "  {}:  {}",
                        addr.get("type").and_then(|v| v.as_str()).unwrap_or(""),
                        addr.get("address").and_then(|v| v.as_str()).unwrap_or("")
                    ));
                }
            }
            if obj
                .pointer("/spec/taints")
                .and_then(|v| v.as_array())
                .map(|a| a.is_empty())
                .unwrap_or(true)
            {
                lines.push("Taints:         <none>".into());
            }
            if let Some(taints) = obj.pointer("/spec/taints").and_then(|v| v.as_array()) {
                let rendered: Vec<String> = taints
                    .iter()
                    .map(|t| {
                        format!(
                            "{}={}:{}",
                            t.get("key").and_then(|v| v.as_str()).unwrap_or(""),
                            t.get("value").and_then(|v| v.as_str()).unwrap_or(""),
                            t.get("effect").and_then(|v| v.as_str()).unwrap_or("")
                        )
                    })
                    .collect();
                lines.push(format!("Taints:         {}", rendered.join(",")));
            }
            lines.push(format!(
                "Unschedulable:  {}",
                obj.pointer("/spec/unschedulable")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            ));
            if let Some(conditions) = obj.pointer("/status/conditions").and_then(|v| v.as_array()) {
                lines.push("Conditions:".into());
                lines.push("  Type             Status  Reason".into());
                for cond in conditions {
                    lines.push(format!(
                        "  {:<17}{:<8}{}",
                        cond.get("type").and_then(|v| v.as_str()).unwrap_or(""),
                        cond.get("status").and_then(|v| v.as_str()).unwrap_or(""),
                        cond.get("reason").and_then(|v| v.as_str()).unwrap_or("")
                    ));
                }
            }
            if let Some(capacity) = obj.pointer("/status/capacity").and_then(|v| v.as_object()) {
                lines.push("Capacity:".into());
                for (k, v) in capacity {
                    lines.push(format!(
                        "  {k}:  {}",
                        v.as_str()
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| v.to_string())
                    ));
                }
            }
            if let Some(alloc) = obj
                .pointer("/status/allocatable")
                .and_then(|v| v.as_object())
            {
                lines.push("Allocatable:".into());
                for (k, v) in alloc {
                    lines.push(format!(
                        "  {k}:  {}",
                        v.as_str()
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| v.to_string())
                    ));
                }
            }
            // Lease/Non-terminated Pods/Allocated resources need extra
            // API calls; cmd_describe appends what it can fetch.
            if let Some(info) = obj.pointer("/status/nodeInfo").and_then(|v| v.as_object()) {
                lines.push("System Info:".into());
                for key in [
                    "machineID",
                    "systemUUID",
                    "bootID",
                    "kernelVersion",
                    "osImage",
                    "operatingSystem",
                    "architecture",
                    "containerRuntimeVersion",
                    "kubeletVersion",
                    "kubeProxyVersion",
                ] {
                    if let Some(v) = info.get(key).and_then(|v| v.as_str()) {
                        lines.push(format!("  {key}:  {v}"));
                    }
                }
            }
            lines
        }
        "statefulsets" | "daemonsets" | "replicasets" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Namespace".into(), obj_namespace(obj).into()),
                    ("CreationTimestamp".into(), s("/metadata/creationTimestamp")),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                    (
                        "Selector".into(),
                        labels_kv(obj, "/spec/selector/matchLabels"),
                    ),
                    (
                        "Replicas".into(),
                        format!(
                            "{} desired | {} ready",
                            i("/spec/replicas"),
                            i("/status/readyReplicas")
                        ),
                    ),
                ],
                24,
            );
            lines.push("Pod Template:".into());
            lines.push(format!(
                "  Labels:       {}",
                labels_kv(obj, "/spec/template/metadata/labels")
            ));
            lines.push("  Containers:".into());
            let containers = obj
                .pointer("/spec/template/spec/containers")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            lines.extend(container_lines(&containers, &[]));
            lines
        }
        "jobs" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                (
                    "Selector".into(),
                    labels_kv(obj, "/spec/selector/matchLabels"),
                ),
                ("Parallelism".into(), i("/spec/parallelism").to_string()),
                ("Completions".into(), i("/spec/completions").to_string()),
                (
                    "Pods Statuses".into(),
                    format!(
                        "{} Active / {} Succeeded / {} Failed",
                        i("/status/active"),
                        i("/status/succeeded"),
                        i("/status/failed")
                    ),
                ),
            ],
            24,
        ),
        "cronjobs" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                ("Schedule".into(), s("/spec/schedule")),
                (
                    "Suspend".into(),
                    obj.pointer("/spec/suspend")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                        .to_string(),
                ),
                ("Last Schedule Time".into(), s("/status/lastScheduleTime")),
                (
                    "Last Successful Time".into(),
                    s("/status/lastSuccessfulTime"),
                ),
            ],
            24,
        ),
        "ingresses" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Namespace".into(), obj_namespace(obj).into()),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Ingress Class".into(), s("/spec/ingressClassName")),
                ],
                24,
            );
            lines.push("Rules:".into());
            if let Some(rules) = obj.pointer("/spec/rules").and_then(|v| v.as_array()) {
                for rule in rules {
                    lines.push(format!(
                        "  Host: {}",
                        rule.get("host").and_then(|v| v.as_str()).unwrap_or("*")
                    ));
                    if let Some(paths) = rule.pointer("/http/paths").and_then(|v| v.as_array()) {
                        for path in paths {
                            lines.push(format!(
                                "    {} -> {}:{}",
                                path.get("path").and_then(|v| v.as_str()).unwrap_or("/"),
                                path.pointer("/backend/service/name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or(""),
                                path.pointer("/backend/service/port/number")
                                    .and_then(|v| v.as_i64())
                                    .unwrap_or(0)
                            ));
                        }
                    }
                }
            }
            lines
        }
        "persistentvolumeclaims" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                ("StorageClass".into(), s("/spec/storageClassName")),
                ("Status".into(), s("/status/phase")),
                ("Volume".into(), s("/spec/volumeName")),
                (
                    "Capacity".into(),
                    obj.pointer("/status/capacity/storage")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                ),
            ],
            24,
        ),
        "configmaps" | "secrets" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Namespace".into(), obj_namespace(obj).into()),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                ],
                24,
            );
            if def.gvr.resource == "secrets" {
                lines.push(format!("Type:  {}", s("/type")));
            }
            lines.push("Data".into());
            lines.push("====".into());
            if let Some(data) = obj.get("data").and_then(|v| v.as_object()) {
                for (key, value) in data {
                    let rendered = if def.gvr.resource == "secrets" {
                        format!(
                            "{} bytes",
                            value
                                .as_str()
                                .map(|s| {
                                    let padding =
                                        s.bytes().rev().take_while(|b| *b == b'=').count();
                                    (s.len() * 3 / 4).saturating_sub(padding)
                                })
                                .unwrap_or(0)
                        )
                    } else {
                        value.as_str().unwrap_or("").to_string()
                    };
                    if def.gvr.resource == "secrets" {
                        lines.push(format!("{key}:  {rendered}"));
                    } else {
                        lines.push(format!("{key}:"));
                        lines.push("----".into());
                        lines.push(rendered);
                        lines.push(String::new());
                    }
                }
            }
            lines
        }
        "namespaces" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                    ("Status".into(), s("/status/phase")),
                ],
                24,
            );
            lines.push("No resource quota.".into());
            lines.push("No LimitRange resource.".into());
            lines
        }
        "serviceaccounts" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                ("Annotations".into(), annotations_kv(obj)),
                (
                    "Image pull secrets".into(),
                    obj.pointer("/imagePullSecrets")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|s| s.get("name").and_then(|v| v.as_str()))
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "<none>".into()),
                ),
            ],
            24,
        ),
        "roles" | "clusterroles" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                ],
                24,
            );
            lines.push("PolicyRule:".into());
            lines.push("  Resources  Non-Resource URLs  Resource Names  Verbs".into());
            lines.push("  ---------  -----------------  --------------  -----".into());
            if let Some(rules) = obj.get("rules").and_then(|v| v.as_array()) {
                let _join = |rule: &Value, key: &str| {
                    rule.get(key)
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default()
                };
                for rule in rules {
                    lines.push(format!(
                        "  {}  {}  {}  {}",
                        join_strs(rule, "resources"),
                        join_strs(rule, "nonResourceURLs"),
                        join_strs(rule, "resourceNames"),
                        join_strs(rule, "verbs")
                    ));
                }
            }
            lines
        }
        "rolebindings" | "clusterrolebindings" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                ("Annotations".into(), annotations_kv(obj)),
                (
                    "Role".into(),
                    format!("{}/{}", s("/roleRef/kind"), s("/roleRef/name")),
                ),
                (
                    "Subjects".into(),
                    obj.get("subjects")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .map(|sub| {
                                    format!(
                                        "{} {}/{}",
                                        sub.get("kind").and_then(|v| v.as_str()).unwrap_or(""),
                                        sub.get("namespace").and_then(|v| v.as_str()).unwrap_or(""),
                                        sub.get("name").and_then(|v| v.as_str()).unwrap_or("")
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default(),
                ),
            ],
            24,
        ),
        "horizontalpodautoscalers" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                ("Annotations".into(), annotations_kv(obj)),
                (
                    "Reference".into(),
                    format!(
                        "{}/{}",
                        s("/spec/scaleTargetRef/kind"),
                        s("/spec/scaleTargetRef/name")
                    ),
                ),
                ("Min replicas".into(), i("/spec/minReplicas").to_string()),
                ("Max replicas".into(), i("/spec/maxReplicas").to_string()),
                (
                    "Deployment pods".into(),
                    format!(
                        "{} current / {} desired",
                        i("/status/currentReplicas"),
                        i("/status/desiredReplicas")
                    ),
                ),
            ],
            24,
        ),
        "networkpolicies" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                (
                    "PodSelector".into(),
                    labels_kv(obj, "/spec/podSelector/matchLabels"),
                ),
                (
                    "Policy Types".into(),
                    obj.pointer("/spec/policyTypes")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default(),
                ),
            ],
            24,
        ),
        "storageclasses" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Provisioner".into(), s("/provisioner")),
                ("ReclaimPolicy".into(), s("/reclaimPolicy")),
                ("VolumeBindingMode".into(), s("/volumeBindingMode")),
                (
                    "AllowVolumeExpansion".into(),
                    obj.get("allowVolumeExpansion")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                        .to_string(),
                ),
            ],
            24,
        ),
        "persistentvolumes" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                ("Annotations".into(), annotations_kv(obj)),
                (
                    "Finalizers".into(),
                    obj.pointer("/metadata/finalizers")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default(),
                ),
                ("StorageClass".into(), s("/spec/storageClassName")),
                ("Status".into(), s("/status/phase")),
                (
                    "Claim".into(),
                    format!(
                        "{}/{}",
                        s("/spec/claimRef/namespace"),
                        s("/spec/claimRef/name")
                    ),
                ),
                (
                    "Reclaim Policy".into(),
                    s("/spec/persistentVolumeReclaimPolicy"),
                ),
                (
                    "Capacity".into(),
                    obj.pointer("/spec/capacity/storage")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                ),
            ],
            24,
        ),
        "endpoints" | "endpointslices" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Namespace".into(), obj_namespace(obj).into()),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                ],
                24,
            );
            if let Some(subsets) = obj.get("subsets").and_then(|v| v.as_array()) {
                for subset in subsets {
                    let addrs: Vec<String> = subset
                        .get("addresses")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|a| {
                                    a.get("ip").and_then(|v| v.as_str()).map(|s| s.to_string())
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    lines.push(format!("Addresses: {}", addrs.join(", ")));
                }
            }
            lines
        }
        "leases" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                ("Holder".into(), s("/spec/holderIdentity")),
                (
                    "LeaseDurationSeconds".into(),
                    i("/spec/leaseDurationSeconds").to_string(),
                ),
                ("RenewTime".into(), s("/spec/renewTime")),
            ],
            24,
        ),
        _ => crate::app::describe_lines(def, obj),
    }
}

// ---- Extra tools (stern/tree/capacity/ctx/ns/popeye/conform/kubecm) ----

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
