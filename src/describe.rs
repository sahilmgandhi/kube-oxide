// SPDX-License-Identifier: Apache-2.0
//! Shared describe core (#88): one implementation of the common
//! describe header/sections, kubectl-style kv/label/annotation/
//! container/condition formatting, and event rendering. The TUI,
//! the agent surface, and `kubectl describe` all call
//! into here; per-kind kubectl layouts stay in kubectl/describe.rs
//! and compose these helpers.

use serde_json::Value;

use crate::resource::{ResourceDef, event_count, event_message, obj_age, obj_name, obj_namespace};

/// Cluster-controlled text in describe output: strip terminal
/// escapes/bidi at the source so every consumer (TUI, agent
/// table, kubectl describe) is safe even if it forgets to clean.
fn clean(text: &str) -> String {
    crate::ui::clean_text(text)
}

/// Cap describe output: a huge CR/spec/label set must not build
/// an unbounded line vector for the TUI/agent/terminal.
fn cap_lines(mut lines: Vec<String>) -> Vec<String> {
    const MAX_DESCRIBE_LINES: usize = 20_000;
    if lines.len() > MAX_DESCRIBE_LINES {
        lines.truncate(MAX_DESCRIBE_LINES);
        lines.push("... describe output truncated".into());
    }
    lines
}

/// String field or "" (the shape every describe layout reads).
fn str_field<'a>(obj: &'a Value, key: &str) -> &'a str {
    obj.get(key).and_then(Value::as_str).unwrap_or("")
}

/// A kubectl-describe-flavored summary with events and per-kind
/// sections.
pub(crate) fn describe_lines(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!("Name:         {}", clean(obj_name(obj))));
    let ns = obj_namespace(obj);
    if !ns.is_empty() {
        lines.push(format!("Namespace:    {}", clean(ns)));
    }
    lines.push(format!(
        "Kind:         {} ({})",
        def.kind,
        def.gvr.to_string_k9s()
    ));
    if let Some(created) = obj
        .pointer("/metadata/creationTimestamp")
        .and_then(Value::as_str)
    {
        lines.push(format!("Created:      {}", clean(created)));
    }
    if let Some(labels) = obj.pointer("/metadata/labels").and_then(Value::as_object) {
        if labels.is_empty() {
            lines.push("Labels:       <none>".into());
        } else {
            for (idx, (k, v)) in labels.iter().enumerate() {
                let prefix = if idx == 0 {
                    "Labels:       "
                } else {
                    "              "
                };
                lines.push(format!(
                    "{prefix}{}={}",
                    clean(k),
                    clean(v.as_str().unwrap_or(""))
                ));
            }
        }
    }
    if let Some(owners) = obj
        .pointer("/metadata/ownerReferences")
        .and_then(Value::as_array)
    {
        for owner in owners {
            lines.push(format!(
                "Controlled By: {}/{}",
                clean(str_field(owner, "kind")),
                clean(str_field(owner, "name"))
            ));
        }
    }
    lines.extend(describe_sections(def, obj));
    for (title, key) in [("Status", "status"), ("Spec", "spec")] {
        match obj.get(key) {
            Some(value) => yaml_section(&mut lines, title, Some(value)),
            None => {
                lines.push(String::new());
                lines.push(format!("{title}:"));
                lines.push("  <none>".into());
            }
        }
    }
    cap_lines(lines)
}

pub(crate) fn yaml_section(lines: &mut Vec<String>, title: &str, value: Option<&Value>) {
    if let Some(value) = value {
        lines.push(String::new());
        lines.push(format!("{title}:"));
        let yaml = crate::yaml::to_string(value).unwrap_or_default();
        for line in yaml.lines().take(20_000) {
            lines.push(format!("  {}", clean(line)));
        }
    }
}

/// One YAML section from a JSON pointer into `obj`.
fn pointer_section(lines: &mut Vec<String>, obj: &Value, title: &str, ptr: &str) {
    yaml_section(lines, title, obj.pointer(ptr));
}

/// One scalar `Label: value` row (label padded to column 14),
/// skipped when the pointer is missing or not a string.
fn scalar_row(lines: &mut Vec<String>, obj: &Value, label: &str, ptr: &str) {
    if let Some(value) = obj.pointer(ptr).and_then(Value::as_str) {
        lines.push(format!("{label:<14}{}", clean(value)));
    }
}

/// Per-kind describe sections (kubectl describe style highlights).
pub(crate) fn describe_sections(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    match def.gvr.resource.as_str() {
        "pods" => {
            pointer_section(&mut lines, obj, "Containers", "/spec/containers");
            pointer_section(&mut lines, obj, "Init Containers", "/spec/initContainers");
            pointer_section(&mut lines, obj, "Conditions", "/status/conditions");
            pointer_section(&mut lines, obj, "Volumes", "/spec/volumes");
            scalar_row(&mut lines, obj, "Node:", "/spec/nodeName");
            scalar_row(&mut lines, obj, "IP:", "/status/podIP");
        }
        "services" => {
            pointer_section(&mut lines, obj, "Ports", "/spec/ports");
            pointer_section(&mut lines, obj, "Selector", "/spec/selector");
            scalar_row(&mut lines, obj, "ClusterIP:", "/spec/clusterIP");
        }
        "deployments" | "statefulsets" | "daemonsets" | "replicasets" => {
            pointer_section(&mut lines, obj, "Strategy", "/spec/strategy");
            pointer_section(
                &mut lines,
                obj,
                "Pod Template Containers",
                "/spec/template/spec/containers",
            );
            pointer_section(&mut lines, obj, "Conditions", "/status/conditions");
        }
        "nodes" => {
            pointer_section(&mut lines, obj, "Capacity", "/status/capacity");
            pointer_section(&mut lines, obj, "Allocatable", "/status/allocatable");
            pointer_section(&mut lines, obj, "Conditions", "/status/conditions");
            pointer_section(&mut lines, obj, "Taints", "/spec/taints");
            pointer_section(&mut lines, obj, "Addresses", "/status/addresses");
        }
        "ingresses" => {
            pointer_section(&mut lines, obj, "Rules", "/spec/rules");
            pointer_section(&mut lines, obj, "TLS", "/spec/tls");
            pointer_section(&mut lines, obj, "Load Balancer", "/status/loadBalancer");
        }
        "persistentvolumeclaims" | "persistentvolumes" => {
            pointer_section(&mut lines, obj, "Capacity", "/status/capacity");
            pointer_section(&mut lines, obj, "Access Modes", "/spec/accessModes");
            pointer_section(&mut lines, obj, "Storage Class", "/spec/storageClassName");
        }
        "jobs" => {
            pointer_section(&mut lines, obj, "Conditions", "/status/conditions");
            pointer_section(
                &mut lines,
                obj,
                "Pod Template Containers",
                "/spec/template/spec/containers",
            );
        }
        "cronjobs" => {
            scalar_row(&mut lines, obj, "Schedule:", "/spec/schedule");
            pointer_section(&mut lines, obj, "Active Jobs", "/status/active");
        }
        "secrets" | "configmaps" => {
            if let Some(data) = obj.get("data").and_then(Value::as_object) {
                lines.push(String::new());
                lines.push("Data keys:".into());
                for key in data.keys() {
                    lines.push(format!("  {}", clean(key)));
                }
            }
        }
        "roles" | "clusterroles" => {
            pointer_section(&mut lines, obj, "Rules", "/rules");
        }
        "rolebindings" | "clusterrolebindings" => {
            pointer_section(&mut lines, obj, "Role Ref", "/roleRef");
            pointer_section(&mut lines, obj, "Subjects", "/subjects");
        }
        "horizontalpodautoscalers" => {
            pointer_section(&mut lines, obj, "Scale Target", "/spec/scaleTargetRef");
            pointer_section(&mut lines, obj, "Metrics", "/spec/metrics");
            pointer_section(&mut lines, obj, "Conditions", "/status/conditions");
        }
        _ => {}
    }
    cap_lines(lines)
}

pub(crate) fn kv_lines(pairs: &[(String, String)], width: usize) -> Vec<String> {
    pairs
        .iter()
        .map(|(k, v)| {
            format!(
                "{:<width$}{}",
                format!("{}:", clean(k)),
                crate::ui::clean_lines(v),
                width = width
            )
        })
        .collect()
}

pub(crate) fn labels_kv(obj: &Value, ptr: &str) -> String {
    match obj.pointer(ptr).and_then(|v| v.as_object()) {
        Some(map) if !map.is_empty() => map
            .iter()
            .map(|(k, v)| format!("{}={}", clean(k), clean(v.as_str().unwrap_or(""))))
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
                .map(|(k, v)| {
                    format!(
                        "{}: {}",
                        clean(k),
                        crate::ui::clean_lines(v.as_str().unwrap_or(""))
                    )
                })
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
        let name = str_field(container, "name");
        lines.push(format!("   {}:", clean(name)));
        let status = statuses
            .iter()
            .find(|s| s.get("name").and_then(|v| v.as_str()) == Some(name));
        if let Some(status) = status
            && let Some(id) = status.get("containerID").and_then(|v| v.as_str())
        {
            lines.push(format!("    Container ID:  {}", clean(id)));
        }
        lines.push(format!(
            "    Image:         {}",
            clean(str_field(container, "image"))
        ));
        if let Some(ports) = container.get("ports").and_then(|v| v.as_array()) {
            for port in ports {
                lines.push(format!(
                    "    Port:          {}/{}",
                    port.get("containerPort")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0),
                    clean(
                        port.get("protocol")
                            .and_then(|v| v.as_str())
                            .unwrap_or("TCP")
                    )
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
                    lines.push(format!(
                        "      {}:  {}",
                        clean(k),
                        clean(v.as_str().unwrap_or(""))
                    ));
                }
            }
        }
        match container.get("env").and_then(|v| v.as_array()) {
            Some(env) if !env.is_empty() => {
                lines.push("    Environment:".into());
                for e in env {
                    lines.push(format!(
                        "      {}:  {}",
                        clean(str_field(e, "name")),
                        clean(str_field(e, "value"))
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
                        clean(str_field(m, "mountPath")),
                        clean(str_field(m, "name")),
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
    cap_lines(lines)
}

/// Conditions table shared by the deployment/pod/node kubectl
/// layouts: `type_width` is the Type column width, `with_reason`
/// adds the Reason column. Empty when the object has none.
pub(crate) fn condition_lines(obj: &Value, type_width: usize, with_reason: bool) -> Vec<String> {
    let Some(conditions) = obj.pointer("/status/conditions").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut lines = vec![
        "Conditions:".into(),
        format!(
            "  {:<type_width$}{}",
            "Type",
            if with_reason {
                "Status  Reason"
            } else {
                "Status"
            }
        ),
    ];
    for cond in conditions {
        let ty = clean(str_field(cond, "type"));
        let status = clean(str_field(cond, "status"));
        if with_reason {
            let reason = clean(str_field(cond, "reason"));
            lines.push(format!("  {ty:<type_width$}{status:<8}{reason}"));
        } else {
            lines.push(format!("  {ty:<type_width$}{status}"));
        }
    }
    cap_lines(lines)
}

/// TUI/agent event block appended after a describe: blank line,
/// `Events (n):`, one `Kind Reason xCount: message` row each.
/// Empty when there are no events.
pub(crate) fn event_lines(events: &[Value]) -> Vec<String> {
    if events.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![String::new(), format!("Events ({}):", events.len())];
    for event in events {
        let kind = event
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("Normal");
        let reason = str_field(event, "reason");
        let message = event_message(event).unwrap_or("");
        let count = event_count(event).unwrap_or(1);
        lines.push(format!(
            "  {} {} x{count}: {}",
            clean(kind),
            clean(reason),
            clean(message)
        ));
    }
    cap_lines(lines)
}

/// kubectl-describe event table (Type/Reason/Age/From/Message),
/// with the leading blank line. Empty when there are no events.
pub(crate) fn event_table_lines(events: &[Value], now_unix: i64) -> Vec<String> {
    if events.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![
        String::new(),
        "Events:".into(),
        "  Type\tReason\tAge\tFrom\tMessage".into(),
    ];
    for event in events {
        lines.push(format!(
            "  {}\t{}\t{}\t{}\t{}",
            clean(str_field(event, "type")),
            clean(str_field(event, "reason")),
            obj_age(event, now_unix),
            clean(
                event
                    .pointer("/source/component")
                    .and_then(|v| v.as_str())
                    .unwrap_or(""),
            ),
            clean(str_field(event, "message")),
        ));
    }
    cap_lines(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource::registry;
    use serde_json::json;

    fn pod() -> (ResourceDef, Value) {
        let def = registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let obj = json!({
            "metadata": {"name": "web-1", "namespace": "default",
                         "labels": {"app": "web"},
                         "creationTimestamp": "2026-01-01T00:00:00Z"},
            "spec": {"nodeName": "node1",
                     "containers": [{"name": "main", "image": "nginx:1"}]},
            "status": {"phase": "Running", "podIP": "10.0.0.1",
                       "conditions": [{"type": "Ready", "status": "True", "reason": "Ok"}]}
        });
        (def, obj)
    }

    #[test]
    fn shared_describe_header_sections_and_helpers() {
        let (def, obj) = pod();
        let lines = describe_lines(&def, &obj);
        assert!(lines.iter().any(|l| l == "Name:         web-1"));
        assert!(lines.iter().any(|l| l.contains("app=web")));
        assert!(lines.iter().any(|l| l == "Node:         node1"));
        assert!(
            describe_sections(&def, &obj)
                .iter()
                .any(|l| l == "Containers:")
        );
        assert_eq!(kv_lines(&[("Name".into(), "x".into())], 6), ["Name: x"]);
        assert_eq!(labels_kv(&obj, "/metadata/labels"), "app=web");
        assert_eq!(annotations_kv(&obj), "<none>");
        let containers = obj.pointer("/spec/containers").unwrap().as_array().unwrap();
        assert!(
            container_lines(containers, &[])
                .iter()
                .any(|l| l.contains("Image:         nginx:1"))
        );
        // Both condition layouts come from the one helper.
        assert_eq!(
            condition_lines(&obj, 15, true)[1],
            "  Type           Status  Reason"
        );
        assert_eq!(
            condition_lines(&obj, 28, false)[1],
            "  Type                        Status"
        );
        assert!(condition_lines(&json!({}), 15, true).is_empty());
    }

    #[test]
    fn describe_lines_are_capped() {
        let (def, mut obj) = pod();
        let labels: serde_json::Map<String, Value> =
            (0..30_000).map(|i| (format!("k{i}"), json!("v"))).collect();
        obj["metadata"]["labels"] = Value::Object(labels);
        let lines = describe_lines(&def, &obj);
        assert!(lines.len() <= 20_001, "{}", lines.len());
        assert!(lines.last().unwrap().contains("truncated"));
    }

    #[test]
    fn shared_event_formatting() {
        let events = vec![json!({
            "type": "Warning", "reason": "BackOff", "message": "restarting",
            "count": 3, "source": {"component": "kubelet"},
            "metadata": {"creationTimestamp": "2026-01-01T00:00:00Z"}
        })];
        let lines = event_lines(&events);
        assert_eq!(lines[1], "Events (1):");
        assert_eq!(lines[2], "  Warning BackOff x3: restarting");
        let table = event_table_lines(&events, 1_767_225_600);
        assert_eq!(table[1], "Events:");
        assert!(table[3].starts_with("  Warning\tBackOff\t"));
        assert!(table[3].ends_with("\tkubelet\trestarting"));
        assert!(event_lines(&[]).is_empty());
        assert!(event_table_lines(&[], 0).is_empty());
    }

    #[test]
    fn describe_output_strips_terminal_injection() {
        let evil = "\x1b]52;c;AAAA\x07\u{202e}evil";
        let events = vec![json!({
            "type": evil, "reason": evil, "message": evil,
            "count": 1, "source": {"component": evil},
            "metadata": {"creationTimestamp": "2026-01-01T00:00:00Z"}
        })];
        for line in event_lines(&events)
            .into_iter()
            .chain(event_table_lines(&events, 1_767_225_600))
        {
            assert!(
                !line.contains('\x1b') && !line.contains('\u{202e}'),
                "{line:?}"
            );
        }
        let containers = vec![json!({"name": evil, "image": evil,
            "env": [{"name": evil, "value": evil}],
            "volumeMounts": [{"mountPath": evil, "name": evil}]})];
        let statuses = vec![json!({"name": evil, "containerID": evil})];
        for line in container_lines(&containers, &statuses) {
            assert!(
                !line.contains('\x1b') && !line.contains('\u{202e}'),
                "{line:?}"
            );
        }
        let cond_obj = json!({"status": {"conditions":
            [{"type": evil, "status": evil, "reason": evil}]}});
        for line in condition_lines(&cond_obj, 15, true) {
            assert!(
                !line.contains('\x1b') && !line.contains('\u{202e}'),
                "{line:?}"
            );
        }
        let (def, mut obj) = pod();
        obj["metadata"]["labels"] = json!({evil: evil});
        obj["metadata"]["annotations"] = json!({"a": evil});
        let text = describe_lines(&def, &obj).join("\n") + &annotations_kv(&obj);
        assert!(
            !text.contains('\x1b') && !text.contains('\u{202e}'),
            "{text:?}"
        );
    }
}
