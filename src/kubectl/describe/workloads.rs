// SPDX-License-Identifier: Apache-2.0
//! describe for deployments/services/pods/nodes/controllers/jobs/ingresses (split from describe.rs, #87).

use super::*;

#[allow(unused_variables)]
pub(crate) fn describe_deployments(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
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
    lines.extend(condition_lines(obj, 15, true));
    lines
}

#[allow(unused_variables)]
pub(crate) fn describe_services(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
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

#[allow(unused_variables)]
pub(crate) fn describe_pods(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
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
    lines.extend(condition_lines(obj, 28, false));
    lines
}

#[allow(unused_variables)]
pub(crate) fn describe_nodes(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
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
    lines.extend(condition_lines(obj, 17, true));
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

#[allow(unused_variables)]
pub(crate) fn describe_controllers(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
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

#[allow(unused_variables)]
pub(crate) fn describe_jobs(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    kv_lines(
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
    )
}

#[allow(unused_variables)]
pub(crate) fn describe_cronjobs(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    kv_lines(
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
    )
}

#[allow(unused_variables)]
pub(crate) fn describe_ingresses(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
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
