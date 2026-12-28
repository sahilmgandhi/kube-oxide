use super::*;

/// Column headers for a resource view. `all_namespaces` adds NAMESPACE,
/// matching k9s.
pub(crate) fn columns_for(def: &ResourceDef, all_namespaces: bool) -> Vec<&'static str> {
    let mut cols: Vec<&'static str> = Vec::new();
    if def.namespaced && all_namespaces {
        cols.push("NAMESPACE");
    }
    cols.push("NAME");
    let extra: &[&str] = match def.gvr.resource.as_str() {
        "pods" => &["READY", "STATUS", "RESTARTS", "CPU", "MEM", "AGE"],
        "deployments" | "statefulsets" => &["READY", "UP-TO-DATE", "AVAILABLE", "AGE"],
        "daemonsets" => &["DESIRED", "CURRENT", "READY", "AGE"],
        "replicasets" => &["DESIRED", "CURRENT", "READY", "AGE"],
        "services" => &["TYPE", "CLUSTER-IP", "EXTERNAL-IP", "PORT(S)", "AGE"],
        "namespaces" => &["STATUS", "AGE"],
        "nodes" => &["STATUS", "ROLES", "CPU", "MEM", "AGE", "VERSION"],
        "jobs" => &["COMPLETIONS", "DURATION", "AGE"],
        "cronjobs" => &["SCHEDULE", "SUSPEND", "ACTIVE", "LAST SCHEDULE", "AGE"],
        "persistentvolumeclaims" => &[
            "STATUS",
            "VOLUME",
            "CAPACITY",
            "ACCESS MODES",
            "STORAGECLASS",
            "AGE",
        ],
        "persistentvolumes" => &[
            "CAPACITY",
            "ACCESS MODES",
            "RECLAIM POLICY",
            "STATUS",
            "CLAIM",
            "STORAGECLASS",
            "AGE",
        ],
        "ingresses" => &["CLASS", "HOSTS", "ADDRESS", "PORTS", "AGE"],
        "configmaps" | "secrets" => &["DATA", "AGE"],
        "serviceaccounts" => &["SECRETS", "AGE"],
        "events" => &["LAST SEEN", "TYPE", "REASON", "OBJECT", "MESSAGE"],
        "horizontalpodautoscalers" => &[
            "REFERENCE",
            "TARGETS",
            "MINPODS",
            "MAXPODS",
            "REPLICAS",
            "AGE",
        ],
        "customresourcedefinitions" => &["GROUP", "VERSIONS", "SCOPE", "AGE"],
        "roles" | "clusterroles" => &["AGE"],
        "rolebindings" | "clusterrolebindings" => &["ROLE", "AGE"],
        _ => &["AGE"],
    };
    cols.extend_from_slice(extra);
    cols
}

pub(crate) fn os(v: Option<&str>) -> String {
    v.unwrap_or_default().to_string()
}

pub(crate) fn oi(v: Option<i64>) -> i64 {
    v.unwrap_or(0)
}

/// Render one object as a table row matching `columns_for`.
/// Each known kind parses its typed projection (#85); unknown
/// kinds (CRDs) only get NAME/AGE from metadata — the generic
/// engine stays `Value`-based for schemaless resources.
pub(crate) fn row_for(
    def: &ResourceDef,
    obj: &Value,
    all_namespaces: bool,
    now: i64,
) -> Vec<String> {
    let mut row: Vec<String> = Vec::new();
    if def.namespaced && all_namespaces {
        row.push(obj_namespace(obj).to_string());
    }
    row.push(obj_name(obj).to_string());
    let age = obj_age(obj, now);
    if row_for_a(def, obj, now, &age, &mut row) {
        return row;
    }
    if row_for_b(def, obj, now, &age, &mut row) {
        return row;
    }
    if row_for_c(def, obj, now, &age, &mut row) {
        return row;
    }
    if row_for_d(def, obj, now, &age, &mut row) {
        return row;
    }
    row.push(age.to_string());

    row
}

fn row_for_a(def: &ResourceDef, obj: &Value, _now: i64, age: &str, row: &mut Vec<String>) -> bool {
    use crate::types as t;
    match def.gvr.resource.as_str() {
        "pods" => {
            let pod = t::Pod::parse(obj);
            let statuses = &pod.status.container_statuses;
            // Native sidecars (initContainers with
            // restartPolicy: Always) count in READY, like
            // kubectl; plain init containers do not.
            let sidecars: Vec<&str> = pod
                .spec
                .init_containers
                .as_deref()
                .unwrap_or_default()
                .iter()
                .filter(|c| c.restart_policy == Some("Always"))
                .filter_map(|c| c.name)
                .collect();
            let total = pod
                .spec
                .containers
                .as_ref()
                .map(|c| c.len())
                .unwrap_or_else(|| statuses.len())
                + sidecars.len();
            let ready = statuses.iter().filter(|c| c.ready).count()
                + pod
                    .status
                    .init_container_statuses
                    .iter()
                    .filter(|c| c.ready && c.name.is_some_and(|n| sidecars.contains(&n)))
                    .count();
            // Saturating: malformed restartCounts near u64::MAX
            // must not overflow-panic the table renderer.
            let restarts: u64 = statuses
                .iter()
                .map(|c| c.restart_count.unwrap_or(0))
                .fold(0u64, u64::saturating_add);
            row.push(format!("{ready}/{total}"));
            row.push(pod_status_pod(&pod));
            row.push(restarts.to_string());
            row.push("n/a".into()); // CPU, filled from metrics in ui
            row.push("n/a".into()); // MEM
            row.push(age.to_string());
        }
        "deployments" | "statefulsets" => {
            let (spec, status) = if def.gvr.resource == "deployments" {
                let d = t::Deployment::parse(obj);
                (d.spec, d.status)
            } else {
                let d = t::StatefulSet::parse(obj);
                (d.spec, d.status)
            };
            row.push(format!(
                "{}/{}",
                oi(status.ready_replicas),
                oi(spec.replicas)
            ));
            row.push(oi(status.updated_replicas).to_string());
            row.push(oi(status.available_replicas).to_string());
            row.push(age.to_string());
        }
        "daemonsets" => {
            let status = t::DaemonSet::parse(obj).status;
            row.push(oi(status.desired_number_scheduled).to_string());
            row.push(oi(status.current_number_scheduled).to_string());
            row.push(oi(status.number_ready).to_string());
            row.push(age.to_string());
        }
        "replicasets" => {
            let rs = t::ReplicaSet::parse(obj);
            row.push(oi(rs.spec.replicas).to_string());
            row.push(oi(rs.status.replicas).to_string());
            row.push(oi(rs.status.ready_replicas).to_string());
            row.push(age.to_string());
        }
        _ => return false,
    }
    true
}

fn row_for_b(def: &ResourceDef, obj: &Value, now: i64, age: &str, row: &mut Vec<String>) -> bool {
    use crate::types as t;
    match def.gvr.resource.as_str() {
        "services" => {
            let svc = t::Service::parse(obj);
            row.push(os(svc.spec.type_));
            row.push(os(svc.spec.cluster_ip));
            let ext = svc
                .status
                .load_balancer
                .ingress
                .first()
                .map(|e| e.display().to_string())
                .unwrap_or_else(|| "<none>".into());
            row.push(ext);
            let ports = svc
                .spec
                .ports
                .iter()
                .flatten()
                .map(|p| format!("{}/{}", oi(p.port), os(p.protocol).if_empty("TCP")))
                .collect::<Vec<_>>()
                .join(",");
            row.push(ports);
            row.push(age.to_string());
        }
        "namespaces" => {
            row.push(os(t::Namespace::parse(obj).status.phase));
            row.push(age.to_string());
        }
        "nodes" => {
            let node = t::Node::parse(obj);
            row.push(node_status_node(&node));
            row.push(node_roles_node(&node));
            row.push("n/a".into()); // CPU
            row.push("n/a".into()); // MEM
            row.push(age.to_string());
            row.push(os(node
                .status
                .node_info
                .as_ref()
                .and_then(|i| i.kubelet_version)));
        }
        "jobs" => {
            let job = t::Job::parse(obj);
            let succeeded = oi(job.status.succeeded);
            row.push(match job.spec.completions {
                Some(c) => format!("{succeeded}/{c}"),
                None => succeeded.to_string(),
            });
            row.push(job_duration(obj, now));
            row.push(age.to_string());
        }
        "cronjobs" => {
            let cj = t::CronJob::parse(obj);
            row.push(os(cj.spec.schedule));
            row.push(cj.spec.suspend.to_string());
            row.push(cj.status.active.len().to_string());
            row.push(
                cj.status
                    .last_schedule_time
                    .and_then(parse_rfc3339_unix)
                    .map(|t| format_age(now - t))
                    .unwrap_or_else(|| "<none>".into()),
            );
            row.push(age.to_string());
        }
        "persistentvolumeclaims" => {
            let pvc = t::PersistentVolumeClaim::parse(obj);
            row.push(os(pvc.status.phase));
            row.push(os(pvc.spec.volume_name));
            row.push(os(pvc.status.capacity.get("storage").copied().flatten()));
            row.push(pvc.spec.access_modes.join(","));
            row.push(os(pvc.spec.storage_class_name));
            row.push(age.to_string());
        }
        _ => return false,
    }
    true
}

fn row_for_c(def: &ResourceDef, obj: &Value, _now: i64, age: &str, row: &mut Vec<String>) -> bool {
    use crate::types as t;
    match def.gvr.resource.as_str() {
        "persistentvolumes" => {
            let pv = t::PersistentVolume::parse(obj);
            row.push(os(pv.spec.capacity.get("storage").copied().flatten()));
            row.push(pv.spec.access_modes.join(","));
            row.push(os(pv.spec.persistent_volume_reclaim_policy));
            row.push(os(pv.status.phase));
            let claim = pv.spec.claim_ref.as_ref();
            let claim_ns = claim.and_then(|c| c.namespace).unwrap_or("");
            let claim_name = claim.and_then(|c| c.name).unwrap_or("");
            row.push(if claim_name.is_empty() {
                String::new()
            } else {
                format!("{claim_ns}/{claim_name}")
            });
            row.push(os(pv.spec.storage_class_name));
            row.push(age.to_string());
        }
        "ingresses" => {
            let ing = t::Ingress::parse(obj);
            row.push(os(ing.spec.ingress_class_name));
            let hosts = ing
                .spec
                .rules
                .iter()
                .flatten()
                .filter_map(|r| r.host)
                .filter(|h| !h.is_empty())
                .collect::<Vec<_>>()
                .join(",");
            row.push(if hosts.is_empty() { "*".into() } else { hosts });
            let addr = ing
                .status
                .load_balancer
                .ingress
                .first()
                .map(|e| e.display().to_string())
                .unwrap_or_default();
            row.push(addr);
            row.push("80".into());
            row.push(age.to_string());
        }
        "configmaps" => {
            row.push(
                t::ConfigMap::parse(obj)
                    .data
                    .map_or(0, |d| d.len())
                    .to_string(),
            );
            row.push(age.to_string());
        }
        "secrets" => {
            row.push(
                t::Secret::parse(obj)
                    .data
                    .map_or(0, |d| d.len())
                    .to_string(),
            );
            row.push(age.to_string());
        }
        "serviceaccounts" => {
            row.push(t::ServiceAccount::parse(obj).secrets.len().to_string());
            row.push(age.to_string());
        }
        _ => return false,
    }
    true
}

fn row_for_d(def: &ResourceDef, obj: &Value, now: i64, age: &str, row: &mut Vec<String>) -> bool {
    use crate::types as t;
    match def.gvr.resource.as_str() {
        "events" => {
            let event = t::Event::parse(obj).unwrap_or_default();
            let last = event
                .last_seen()
                .or(event.metadata.creation_timestamp)
                .and_then(parse_rfc3339_unix)
                .map(|t| format_age(now - t))
                .unwrap_or_default();
            row.push(last);
            row.push(os(event.type_));
            row.push(os(event.reason));
            let (kind, name) = event.object();
            row.push(format!(
                "{}/{}",
                kind.unwrap_or_default().to_lowercase(),
                name.unwrap_or_default()
            ));
            row.push(event.message().unwrap_or_default().to_string());
        }
        "horizontalpodautoscalers" => {
            let hpa = t::HorizontalPodAutoscaler::parse(obj);
            let target = hpa.spec.scale_target_ref.as_ref();
            row.push(format!(
                "{}/{}",
                target.and_then(|r| r.kind).unwrap_or(""),
                target.and_then(|r| r.name).unwrap_or("")
            ));
            row.push(String::new()); // TARGETS needs metrics math
            row.push(oi(hpa.spec.min_replicas).to_string());
            row.push(oi(hpa.spec.max_replicas).to_string());
            row.push(oi(hpa.status.current_replicas).to_string());
            row.push(age.to_string());
        }
        "customresourcedefinitions" => {
            let crd = t::CustomResourceDefinition::parse(obj);
            row.push(os(crd.spec.group));
            let versions = crd
                .spec
                .versions
                .iter()
                .flatten()
                .map(|v| v.name.unwrap_or(""))
                .collect::<Vec<_>>()
                .join(",");
            row.push(versions);
            row.push(os(crd.spec.scope));
            row.push(age.to_string());
        }
        "rolebindings" | "clusterrolebindings" => {
            let binding = t::RoleBinding::parse(obj);
            let role = binding.role_ref.as_ref();
            row.push(format!(
                "{}/{}",
                role.and_then(|r| r.kind).unwrap_or(""),
                role.and_then(|r| r.name).unwrap_or("")
            ));
            row.push(age.to_string());
        }
        _ => return false,
    }
    true
}

pub(crate) trait IfEmpty {
    fn if_empty(self, fallback: &str) -> String;
}
impl IfEmpty for String {
    fn if_empty(self, fallback: &str) -> String {
        if self.is_empty() {
            fallback.to_string()
        } else {
            self
        }
    }
}

/// Pod STATUS the way kubectl/k9s derive it: waiting/terminated reason wins
/// over phase.
pub(crate) fn pod_status(obj: &Value) -> String {
    pod_status_pod(&crate::types::Pod::parse(obj))
}

fn pod_status_pod(pod: &crate::types::Pod<'_>) -> String {
    if pod.metadata.deletion_timestamp.is_some() {
        return "Terminating".into();
    }
    let statuses = &pod.status.container_statuses;
    for c in statuses {
        if let Some(reason) = c.state.waiting.as_ref().and_then(|w| w.reason)
            && (reason != "ContainerCreating" || statuses.len() == 1)
        {
            return reason.to_string();
        }
        if let Some(reason) = c.state.terminated.as_ref().and_then(|t| t.reason)
            && reason != "Completed"
        {
            return reason.to_string();
        }
    }
    if let Some(reason) = pod.status.reason {
        return reason.to_string();
    }
    // kubectl/k9s display Succeeded pods as Completed.
    match pod.status.phase {
        Some("Succeeded") => "Completed".into(),
        phase => os(phase).if_empty("Unknown"),
    }
}

pub(crate) fn node_status(obj: &Value) -> String {
    node_status_node(&crate::types::Node::parse(obj))
}

fn node_status_node(node: &crate::types::Node<'_>) -> String {
    let mut status = "Unknown".to_string();
    for c in node.status.conditions.iter().flatten() {
        if c.type_ == Some("Ready") {
            status = if c.status == Some("True") {
                "Ready".into()
            } else {
                "NotReady".into()
            };
        }
    }
    if node.spec.unschedulable {
        status.push_str(",SchedulingDisabled");
    }
    status
}

fn node_roles_node(node: &crate::types::Node<'_>) -> String {
    let mut roles = Vec::new();
    for (key, _) in node.metadata.label_entries() {
        if let Some(role) = key.strip_prefix("node-role.kubernetes.io/")
            && !role.is_empty()
        {
            roles.push(role.to_string());
        }
    }
    if roles.is_empty() {
        "<none>".into()
    } else {
        roles.join(",")
    }
}

pub(crate) fn job_duration(obj: &Value, now: i64) -> String {
    let job = crate::types::Job::parse(obj);
    let start = job.status.start_time.and_then(parse_rfc3339_unix);
    let end = job
        .status
        .completion_time
        .and_then(parse_rfc3339_unix)
        .unwrap_or(now);
    match start {
        Some(st) => format_age(end - st),
        None => String::new(),
    }
}

/// Is this row in a "bad" state k9s would paint red/yellow?
/// Returns 0 = ok, 1 = warn, 2 = error.
pub(crate) fn row_health(def: &ResourceDef, obj: &Value) -> u8 {
    use crate::types as t;
    match def.gvr.resource.as_str() {
        "pods" => match pod_status(obj).as_str() {
            "Running" | "Succeeded" | "Completed" => 0,
            "Pending" | "ContainerCreating" | "Terminating" => 1,
            _ => 2,
        },
        "deployments" | "statefulsets" | "replicasets" => {
            let (spec, status) = match def.gvr.resource.as_str() {
                "deployments" => {
                    let d = t::Deployment::parse(obj);
                    (d.spec, d.status)
                }
                "statefulsets" => {
                    let d = t::StatefulSet::parse(obj);
                    (d.spec, d.status)
                }
                _ => {
                    let d = t::ReplicaSet::parse(obj);
                    (d.spec, d.status)
                }
            };
            let desired = oi(spec.replicas);
            let ready = oi(status.ready_replicas);
            if desired == 0 || ready >= desired {
                0
            } else if ready == 0 {
                2
            } else {
                1
            }
        }
        "nodes" => {
            if node_status(obj).starts_with("Ready") {
                0
            } else {
                2
            }
        }
        "namespaces" => {
            if t::Namespace::parse(obj).status.phase == Some("Active") {
                0
            } else {
                1
            }
        }
        "persistentvolumeclaims" => {
            if t::PersistentVolumeClaim::parse(obj).status.phase == Some("Bound") {
                0
            } else {
                1
            }
        }
        "events" if t::Event::parse(obj).and_then(|e| e.type_) == Some("Warning") => 1,
        _ => 0,
    }
}
