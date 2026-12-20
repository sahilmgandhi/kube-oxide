// SPDX-License-Identifier: Apache-2.0
//! describe for deployments/services/pods/nodes/controllers/jobs/ingresses (split from describe.rs, #87).

use super::*;
use crate::types as t;

fn os(v: Option<&str>) -> String {
    v.unwrap_or("").to_string()
}

fn oi(v: Option<i64>) -> i64 {
    v.unwrap_or(0)
}

pub(crate) fn describe_deployments(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let dep = t::Deployment::parse(obj);
    let desired = oi(dep.spec.replicas);
    let strategy = dep.spec.strategy.as_ref();
    let rolling = strategy.and_then(|s| s.rolling_update.as_ref());
    let mut lines = kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            (
                "CreationTimestamp".into(),
                os(dep.metadata.creation_timestamp),
            ),
            ("Labels".into(), labels_kv(dep.metadata.labels.as_ref())),
            ("Annotations".into(), annotations_kv(&dep.metadata)),
            (
                "Selector".into(),
                labels_kv(
                    dep.spec
                        .selector
                        .as_ref()
                        .and_then(|s| s.match_labels.as_ref()),
                ),
            ),
            (
                "Replicas".into(),
                format!(
                    "{desired} desired | {} updated | {} total | {} available | {} unavailable",
                    oi(dep.status.updated_replicas),
                    oi(dep.status.replicas),
                    oi(dep.status.available_replicas),
                    oi(dep.status.unavailable_replicas)
                ),
            ),
            (
                "StrategyType".into(),
                strategy
                    .and_then(|s| s.type_)
                    .unwrap_or("RollingUpdate")
                    .into(),
            ),
            (
                "RollingUpdateStrategy".into(),
                format!(
                    "{} max unavailable, {} max surge",
                    rolling
                        .and_then(|r| r.max_unavailable.as_deref())
                        .unwrap_or("25%"),
                    rolling
                        .and_then(|r| r.max_surge.as_deref())
                        .unwrap_or("25%")
                ),
            ),
            (
                "MinReadySeconds".into(),
                oi(dep.spec.min_ready_seconds).to_string(),
            ),
        ],
        24,
    );
    lines.push("Pod Template:".into());
    let template = dep.spec.template.as_ref();
    lines.push(format!(
        "  Labels:       {}",
        labels_kv(template.and_then(|t| t.metadata.labels.as_ref()))
    ));
    lines.push("  Containers:".into());
    let containers = template
        .and_then(|t| t.spec.containers.as_deref())
        .unwrap_or(&[]);
    lines.extend(container_lines(containers, &[]));
    let conditions = t::StatusConditions::parse(obj);
    lines.extend(condition_lines(
        conditions.status.conditions.as_deref(),
        15,
        true,
    ));
    lines
}

pub(crate) fn describe_services(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let svc = t::Service::parse(obj);
    let mut pairs = vec![
        ("Name".into(), obj_name(obj).into()),
        ("Namespace".into(), obj_namespace(obj).into()),
        ("Labels".into(), labels_kv(svc.metadata.labels.as_ref())),
        ("Annotations".into(), annotations_kv(&svc.metadata)),
        (
            "Selector".into(),
            labels_kv(svc.spec.selector.as_ref().and_then(|s| s.as_ref())),
        ),
        ("Type".into(), svc.spec.type_.unwrap_or("ClusterIP").into()),
        ("IP".into(), os(svc.spec.cluster_ip)),
    ];
    if let Some(ports) = &svc.spec.ports {
        for port in ports {
            pairs.push((
                "Port".into(),
                format!(
                    "{}  {}/{}",
                    port.name.unwrap_or("<unset>"),
                    oi(port.port),
                    port.protocol.unwrap_or("TCP")
                ),
            ));
            pairs.push((
                "TargetPort".into(),
                format!(
                    "{}/{}",
                    port.target_port
                        .as_ref()
                        .map(|v| v.render().trim_matches('"').to_string())
                        .unwrap_or_default(),
                    port.protocol.unwrap_or("TCP")
                ),
            ));
            if let Some(node_port) = port.node_port {
                pairs.push(("NodePort".into(), node_port.to_string()));
            }
        }
    }
    pairs.push((
        "Session Affinity".into(),
        svc.spec.session_affinity.unwrap_or("None").into(),
    ));
    kv_lines(&pairs, 24)
}

pub(crate) fn describe_pods(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let pod = t::Pod::parse(obj);
    let mut lines = kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("Priority".into(), oi(pod.spec.priority).to_string()),
            ("Node".into(), os(pod.spec.node_name)),
            ("Start Time".into(), os(pod.status.start_time)),
            ("Labels".into(), labels_kv(pod.metadata.labels.as_ref())),
            ("Annotations".into(), annotations_kv(&pod.metadata)),
            ("Status".into(), os(pod.status.phase)),
            ("IP".into(), os(pod.status.pod_ip)),
        ],
        16,
    );
    lines.push("Containers:".into());
    let containers = pod.spec.containers.as_deref().unwrap_or(&[]);
    lines.extend(container_lines(containers, &pod.status.container_statuses));
    lines.extend(condition_lines(pod.status.conditions.as_deref(), 28, false));
    lines
}

pub(crate) fn describe_nodes(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let node = t::Node::parse(obj);
    let roles: Vec<&str> = node
        .metadata
        .label_entries()
        .filter_map(|(k, _)| k.strip_prefix("node-role.kubernetes.io/"))
        .collect();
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
            ("Labels".into(), labels_kv(node.metadata.labels.as_ref())),
            ("Annotations".into(), annotations_kv(&node.metadata)),
            (
                "CreationTimestamp".into(),
                os(node.metadata.creation_timestamp),
            ),
            ("ProviderID".into(), os(node.spec.provider_id)),
        ],
        20,
    );
    if let Some(addrs) = &node.status.addresses {
        lines.push("Addresses:".into());
        for addr in addrs {
            lines.push(format!(
                "  {}:  {}",
                addr.type_.unwrap_or(""),
                addr.address.unwrap_or("")
            ));
        }
    }
    // Exact old rendering: an empty taints list prints both
    // the <none> line and an empty rendered line.
    if node
        .spec
        .taints
        .as_ref()
        .map(|a| a.is_empty())
        .unwrap_or(true)
    {
        lines.push("Taints:         <none>".into());
    }
    if let Some(taints) = &node.spec.taints {
        let rendered: Vec<String> = taints
            .iter()
            .map(|t| {
                format!(
                    "{}={}:{}",
                    t.key.unwrap_or(""),
                    t.value.unwrap_or(""),
                    t.effect.unwrap_or("")
                )
            })
            .collect();
        lines.push(format!("Taints:         {}", rendered.join(",")));
    }
    lines.push(format!("Unschedulable:  {}", node.spec.unschedulable));
    lines.extend(condition_lines(node.status.conditions.as_deref(), 17, true));
    if let Some(capacity) = &node.status.capacity {
        lines.push("Capacity:".into());
        for (k, v) in capacity {
            lines.push(format!("  {k}:  {}", v.render()));
        }
    }
    if let Some(alloc) = &node.status.allocatable {
        lines.push("Allocatable:".into());
        for (k, v) in alloc {
            lines.push(format!("  {k}:  {}", v.render()));
        }
    }
    // Lease/Non-terminated Pods/Allocated resources need extra
    // API calls; cmd_describe appends what it can fetch.
    if let Some(info) = &node.status.node_info {
        lines.push("System Info:".into());
        for (key, v) in info.describe_rows() {
            lines.push(format!("  {key}:  {v}"));
        }
    }
    lines
}

pub(crate) fn describe_controllers(def: &ResourceDef, obj: &Value) -> Vec<String> {
    // StatefulSet/DaemonSet/ReplicaSet share the replica spec;
    // DaemonSet has no spec.replicas/status.readyReplicas, which
    // read as 0 exactly like the old pointer walk.
    let (meta, spec, ready) = match def.gvr.resource.as_str() {
        "daemonsets" => {
            let ds = t::DaemonSet::parse(obj);
            (ds.metadata, ds.spec, None)
        }
        "replicasets" => {
            let rs = t::ReplicaSet::parse(obj);
            (rs.metadata, rs.spec, rs.status.ready_replicas)
        }
        _ => {
            let sts = t::StatefulSet::parse(obj);
            (sts.metadata, sts.spec, sts.status.ready_replicas)
        }
    };
    let mut lines = kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("CreationTimestamp".into(), os(meta.creation_timestamp)),
            ("Labels".into(), labels_kv(meta.labels.as_ref())),
            ("Annotations".into(), annotations_kv(&meta)),
            (
                "Selector".into(),
                labels_kv(spec.selector.as_ref().and_then(|s| s.match_labels.as_ref())),
            ),
            (
                "Replicas".into(),
                format!("{} desired | {} ready", oi(spec.replicas), oi(ready)),
            ),
        ],
        24,
    );
    lines.push("Pod Template:".into());
    let template = spec.template.as_ref();
    lines.push(format!(
        "  Labels:       {}",
        labels_kv(template.and_then(|t| t.metadata.labels.as_ref()))
    ));
    lines.push("  Containers:".into());
    let containers = template
        .and_then(|t| t.spec.containers.as_deref())
        .unwrap_or(&[]);
    lines.extend(container_lines(containers, &[]));
    lines
}

pub(crate) fn describe_jobs(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let job = t::Job::parse(obj);
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            (
                "Selector".into(),
                labels_kv(
                    job.spec
                        .selector
                        .as_ref()
                        .and_then(|s| s.match_labels.as_ref()),
                ),
            ),
            ("Parallelism".into(), oi(job.spec.parallelism).to_string()),
            ("Completions".into(), oi(job.spec.completions).to_string()),
            (
                "Pods Statuses".into(),
                format!(
                    "{} Active / {} Succeeded / {} Failed",
                    oi(job.status.active),
                    oi(job.status.succeeded),
                    oi(job.status.failed)
                ),
            ),
        ],
        24,
    )
}

pub(crate) fn describe_cronjobs(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let cj = t::CronJob::parse(obj);
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("Schedule".into(), os(cj.spec.schedule)),
            ("Suspend".into(), cj.spec.suspend.to_string()),
            (
                "Last Schedule Time".into(),
                os(cj.status.last_schedule_time),
            ),
            (
                "Last Successful Time".into(),
                os(cj.status.last_successful_time),
            ),
        ],
        24,
    )
}

pub(crate) fn describe_ingresses(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let ing = t::Ingress::parse(obj);
    let mut lines = kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("Labels".into(), labels_kv(ing.metadata.labels.as_ref())),
            ("Ingress Class".into(), os(ing.spec.ingress_class_name)),
        ],
        24,
    );
    lines.push("Rules:".into());
    if let Some(rules) = &ing.spec.rules {
        for rule in rules {
            lines.push(format!("  Host: {}", rule.host.unwrap_or("*")));
            if let Some(paths) = rule.http.as_ref().and_then(|h| h.paths.as_ref()) {
                for path in paths {
                    let service = path.backend.as_ref().and_then(|b| b.service.as_ref());
                    lines.push(format!(
                        "    {} -> {}:{}",
                        path.path.unwrap_or("/"),
                        service.and_then(|s| s.name).unwrap_or(""),
                        oi(service.and_then(|s| s.port).and_then(|p| p.number))
                    ));
                }
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn def(resource: &str, kind: &str) -> ResourceDef {
        ResourceDef {
            gvr: crate::resource::Gvr::new("apps", "v1", resource),
            kind: kind.into(),
            namespaced: true,
            aliases: &[],
        }
    }

    #[test]
    fn describe_deployment_smoke() {
        let dep = json!({"metadata": {"name": "web", "namespace": "default"},
            "spec": {"replicas": 3, "selector": {"matchLabels": {"app": "web"}},
                     "template": {"spec": {"containers": [{"name": "web", "image": "nginx:1.27"}]}}},
            "status": {"readyReplicas": 3, "availableReplicas": 3}});
        let lines = describe_deployments(&def("deployments", "Deployment"), &dep);
        assert!(lines.iter().any(|l| l.contains("3")), "{lines:?}");
        assert!(!lines.is_empty());
    }
}
