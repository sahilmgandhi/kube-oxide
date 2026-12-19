// SPDX-License-Identifier: Apache-2.0
//! Built-in demo data (`--demo`): lets anyone try the TUI without a
//! cluster. k9s has no equivalent; this is a kube-oxide extra and also
//! doubles as fixture data for UI tests.

use serde_json::{Value, json};

use crate::resource::{Gvr, now_unix};

fn ts(offset_secs: i64) -> String {
    // Format unix time as RFC3339 UTC without a date crate.
    let t = now_unix() - offset_secs;
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn pod(
    ns: &str,
    name: &str,
    phase: &str,
    ready: bool,
    restarts: i64,
    age: i64,
    app: &str,
) -> Value {
    let waiting = if phase == "CrashLoopBackOff" {
        json!({"waiting": {"reason": "CrashLoopBackOff", "message": "back-off 5m0s restarting failed container"}})
    } else if phase == "Pending" {
        json!({"waiting": {"reason": "ContainerCreating"}})
    } else {
        json!({"running": {"startedAt": ts(age)}})
    };
    json!({
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": name, "namespace": ns, "creationTimestamp": ts(age),
                     "labels": {"app": app}, "uid": format!("demo-{name}")},
        "spec": {"nodeName": "node-1", "containers": [{"name": app, "image": format!("{app}:1.2.3"),
                 "ports": [{"containerPort": 8080}]}]},
        "status": {"phase": if phase == "CrashLoopBackOff" { "Running" } else { phase },
                   "podIP": "10.0.0.17", "hostIP": "192.168.1.10",
                   "containerStatuses": [{"name": app, "ready": ready,
                                           "restartCount": restarts, "state": waiting,
                                           "image": format!("{app}:1.2.3")}]}
    })
}

pub fn demo_objects(gvr: &Gvr) -> Vec<Value> {
    match gvr.resource.as_str() {
        "pods" => vec![
            pod(
                "default",
                "web-7d9c4b6f8-abc12",
                "Running",
                true,
                0,
                7_200,
                "web",
            ),
            pod(
                "default",
                "web-7d9c4b6f8-def34",
                "Running",
                true,
                1,
                7_100,
                "web",
            ),
            pod(
                "default",
                "api-5b8f7c9d6-ghi56",
                "CrashLoopBackOff",
                false,
                14,
                3_600,
                "api",
            ),
            pod(
                "kube-system",
                "coredns-6f6b679f8f-jkl78",
                "Running",
                true,
                0,
                864_000,
                "coredns",
            ),
            pod(
                "kube-system",
                "kube-proxy-mno90",
                "Running",
                true,
                0,
                864_000,
                "kube-proxy",
            ),
            pod("prod", "worker-0", "Pending", false, 0, 180, "worker"),
        ],
        "deployments" => vec![
            json!({"apiVersion": "apps/v1", "kind": "Deployment",
                   "metadata": {"name": "web", "namespace": "default", "creationTimestamp": ts(172_800),
                                "labels": {"app": "web"}},
                   "spec": {"replicas": 2, "selector": {"matchLabels": {"app": "web"}}},
                   "status": {"readyReplicas": 2, "updatedReplicas": 2, "availableReplicas": 2}}),
            json!({"apiVersion": "apps/v1", "kind": "Deployment",
                   "metadata": {"name": "api", "namespace": "default", "creationTimestamp": ts(86_400),
                                "labels": {"app": "api"}},
                   "spec": {"replicas": 3, "selector": {"matchLabels": {"app": "api"}}},
                   "status": {"readyReplicas": 1, "updatedReplicas": 3, "availableReplicas": 1}}),
        ],
        "services" => vec![
            json!({"apiVersion": "v1", "kind": "Service",
                   "metadata": {"name": "kubernetes", "namespace": "default", "creationTimestamp": ts(864_000)},
                   "spec": {"type": "ClusterIP", "clusterIP": "10.96.0.1",
                            "ports": [{"port": 443, "protocol": "TCP"}]},
                   "status": {"loadBalancer": {}}}),
            json!({"apiVersion": "v1", "kind": "Service",
                   "metadata": {"name": "web", "namespace": "default", "creationTimestamp": ts(172_800)},
                   "spec": {"type": "LoadBalancer", "clusterIP": "10.96.0.42",
                            "ports": [{"port": 80, "protocol": "TCP"}, {"port": 443, "protocol": "TCP"}]},
                   "status": {"loadBalancer": {"ingress": [{"ip": "203.0.113.7"}]}}}),
        ],
        "namespaces" => ["default", "kube-system", "kube-public", "prod"]
            .iter()
            .map(|ns| {
                json!({"apiVersion": "v1", "kind": "Namespace",
                       "metadata": {"name": ns, "creationTimestamp": ts(864_000)},
                       "status": {"phase": "Active"}})
            })
            .collect(),
        "nodes" => vec![
            json!({"apiVersion": "v1", "kind": "Node",
                   "metadata": {"name": "node-1", "creationTimestamp": ts(864_000),
                                "labels": {"node-role.kubernetes.io/control-plane": ""}},
                   "spec": {},
                   "status": {"conditions": [{"type": "Ready", "status": "True"}],
                              "nodeInfo": {"kubeletVersion": "v1.34.0"}}}),
            json!({"apiVersion": "v1", "kind": "Node",
                   "metadata": {"name": "node-2", "creationTimestamp": ts(864_000), "labels": {}},
                   "spec": {"unschedulable": true},
                   "status": {"conditions": [{"type": "Ready", "status": "False"}],
                              "nodeInfo": {"kubeletVersion": "v1.34.0"}}}),
        ],
        "configmaps" => vec![json!({"apiVersion": "v1", "kind": "ConfigMap",
                   "metadata": {"name": "web-config", "namespace": "default", "creationTimestamp": ts(7_200)},
                   "data": {"LOG_LEVEL": "info", "FEATURE_X": "on"}})],
        "secrets" => vec![
            json!({"apiVersion": "v1", "kind": "Secret", "type": "Opaque",
                   "metadata": {"name": "api-token", "namespace": "default", "creationTimestamp": ts(7_200)},
                   "data": {"token": "ZGVtby10b2tlbg=="}}),
            json!({"apiVersion": "v1", "kind": "Secret", "type": "helm.sh/release.v1",
                   "metadata": {"name": "sh.helm.release.v1.web.v3", "namespace": "default",
                                "labels": {"owner": "helm", "name": "web", "version": "3"},
                                "creationTimestamp": ts(7_200)},
                   "data": {"release": "H4sIAAqNH2sC/2XOPQ+CMBgE4L9E/WZgkEbI24gGTSztBhRpS6kDabT8eiG6sd49yV3jiWMUGdCvFqwwTMEAmKx4QcaShm7OM/9uod/Kij7GOk00v8NuMh2nXAr6CUDNvXG8P6irivdgLwErbqj2f1fEQ7U2hmMSnvFRsZWUtc1/tkdGpEk3eTlvNYs/SJdp4gVe/gJ9cpnajGBR+Myj6AtEfuhCzAAAAA=="}}),
        ],
        "rolebindings" => vec![
            json!({"apiVersion": "rbac.authorization.k8s.io/v1", "kind": "RoleBinding",
                   "metadata": {"name": "web-admin", "namespace": "default", "creationTimestamp": ts(7_200)},
                   "roleRef": {"kind": "Role", "name": "admin"},
                   "subjects": [{"kind": "User", "name": "sahil"},
                                {"kind": "Group", "name": "developers"},
                                {"kind": "ServiceAccount", "name": "web", "namespace": "default"}]}),
        ],
        "clusterrolebindings" => vec![
            json!({"apiVersion": "rbac.authorization.k8s.io/v1", "kind": "ClusterRoleBinding",
                   "metadata": {"name": "cluster-admins", "creationTimestamp": ts(7_200)},
                   "roleRef": {"kind": "ClusterRole", "name": "cluster-admin"},
                   "subjects": [{"kind": "Group", "name": "system:masters"}]}),
        ],
        "events" => vec![
            json!({"apiVersion": "events.k8s.io/v1", "kind": "Event", "type": "Warning",
                   "reason": "BackOff", "note": "Back-off restarting failed container api",
                   "metadata": {"name": "api-5b8f7c9d6-ghi56.17", "namespace": "default",
                                "creationTimestamp": ts(600)},
                   "regarding": {"kind": "Pod", "name": "api-5b8f7c9d6-ghi56"},
                   "deprecatedCount": 12, "deprecatedLastTimestamp": ts(60), "eventTime": ts(600)}),
            json!({"apiVersion": "events.k8s.io/v1", "kind": "Event", "type": "Normal",
                   "reason": "Started", "note": "Started container web",
                   "metadata": {"name": "web-7d9c4b6f8-abc12.18", "namespace": "default",
                                "creationTimestamp": ts(7_200)},
                   "regarding": {"kind": "Pod", "name": "web-7d9c4b6f8-abc12"},
                   "deprecatedCount": 1, "deprecatedLastTimestamp": ts(7_200), "eventTime": ts(7_200)}),
        ],
        _ => Vec::new(),
    }
}

pub fn demo_logs(pod: &str) -> String {
    format!(
        "2026-12-14T03:00:01Z {pod} starting up\n\
         2026-12-14T03:00:02Z {pod} listening on :8080\n\
         2026-12-14T03:00:05Z {pod} GET /healthz 200 1ms\n\
         2026-12-14T03:01:05Z {pod} GET / 200 12ms\n\
         (demo logs — connect to a cluster for the real thing)\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn demo_data() {
        assert!(!demo_logs("web-0").is_empty());
        assert_eq!(civil_from_days(0), (1970, 1, 1));
    }
}
